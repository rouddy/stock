//! MCP(Model Context Protocol) 서버 — JSON-RPC 2.0 메시지 처리.
//!
//! 전송 계층과 무관한 `handle_raw`를 두고, 두 가지 전송으로 노출한다.
//!   - Streamable HTTP: Rocket `POST /mcp` (web.rs) — 요청마다 application/json 단일 응답
//!   - stdio: `stock-portfolio mcp` — 줄 단위 JSON-RPC (Claude Desktop 등 로컬 클라이언트용)
//!
//! 도구(tools)만 제공한다. 실제 매매·주문 기능은 없다.
//! 계좌·시세·환율·보유 수량/평가액 직접 변경 같은 사실(원장) 데이터 수정은 MCP에서 제공하지 않으며 REST API로 처리한다.

use anyhow::{Context, Result, bail};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::summary::{self, HoldingFilter, StockFilter};
use crate::{model, ops, kb::Kb};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "가족 투자 포트폴리오의 현황을 조회하고, 종목(모니터링·분류·목표)과 자산배분 전략을 관리하는 서버입니다. \
실제 매매·주문 기능은 없습니다.\n\
- 금액은 원화(KRW) 환산 기준, 비중은 % 단위(0~100)입니다.\n\
- 3단계 구조: 자산군(가족 전체 대비 목표) → 주 섹터(주식 위험자산 내부 목표) → 개별 종목 한도 및 목표.\n\
- 종목(stocks)과 보유 잔고(holdings)의 분리:\n\
  · stocks는 모니터링·분류·목표 비중 관리 단위(1종목 1행)입니다. 보유 종목은 자동으로 stocks에 포함되며, 미보유 관심·목표 종목도 upsert_stocks로 추가할 수 있습니다.\n\
  · delete_stocks는 연결된 보유 주식이 0일 때만 성공합니다(보유 중인 종목은 삭제 불가).\n\
  · holdings는 계좌별 실제 보유 원장(수량·가격·평가액·매입가·손익)이며 list_holdings로 조회합니다.\n\
- 역할 경계(사실 데이터 보호): 계좌 등록/삭제, 시세·환율·평가 기준일 직접 갱신, 보유 잔고 직접 수정/삭제는 MCP에서 불가능하며 REST API(/api/accounts, /api/market-data, /api/holdings)로 처리해야 합니다.\n\
- 주식 종목은 주 섹터 하나에만 속하고, 다른 사업 노출은 exposures 태그로만 기록합니다(중복 합산 금지).\n\
- 전략 원칙과 점검 규칙은 get_strategy 결과의 settings.notes에 있으니 조언 전에 확인하세요.\n\
- 후보 근거는 query_kb, ETF 비교는 list_etf_benchmarks → compare_sector_etf를 사용하세요. 조회 기준일과 출처를 표시하세요.\n\
- 관심종목만 등록할지 비중도 조정할지 사용자에게 확인하세요. 섹터 내 % 변경은 preview_sector_allocation 결과를 제시하고 사용자가 승인한 동일 입력과 preview_id로 apply_sector_allocation을 호출하세요.";

// ───────────────────────── JSON-RPC ─────────────────────────

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Http { oauth: bool },
    Stdio,
}

const LOCAL_XLSX_TOOL: &str = "import_holdings_xlsx";

/// 원문 메시지 하나(또는 배치)를 처리한다. 응답할 것이 없으면(알림 등) None.
pub async fn handle_raw(db: &DatabaseConnection, kb: Option<&Kb>, raw: &str, transport: Transport) -> Option<String> {
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => return Some(error_response(Value::Null, -32700, &format!("Parse error: {e}")).to_string()),
    };
    let out = match parsed {
        Value::Array(items) if items.is_empty() => Some(error_response(Value::Null, -32600, "Invalid Request: empty batch")),
        Value::Array(items) => {
            let mut responses = Vec::new();
            for item in items {
                if let Some(r) = handle_message(db, kb, item, transport).await {
                    responses.push(r);
                }
            }
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        single => handle_message(db, kb, single, transport).await,
    };
    out.map(|v| v.to_string())
}

async fn handle_message(db: &DatabaseConnection, kb: Option<&Kb>, msg: Value, transport: Transport) -> Option<Value> {
    let Value::Object(obj) = msg else {
        return Some(error_response(Value::Null, -32600, "Invalid Request"));
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // 클라이언트가 보낸 응답(result/error)은 서버가 요청을 보내지 않으므로 무시한다.
        if obj.contains_key("result") || obj.contains_key("error") {
            return None;
        }
        return Some(error_response(id.unwrap_or(Value::Null), -32600, "Invalid Request"));
    };
    // id가 없으면 알림(notification) — 응답하지 않는다. (notifications/initialized 등)
    let id = id?;
    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(initialize(&params, transport)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions(transport) })),
        "tools/call" => tools_call(db, kb, &params, transport).await,
        // 광고하지 않은 기능이지만 일부 클라이언트가 호출하므로 빈 목록으로 응답한다.
        "resources/list" => Ok(json!({ "resources": [] })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        _ => Err((-32601, format!("Method not found: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => error_response(id, code, &message),
    })
}

fn initialize(params: &Value, transport: Transport) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested
        .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": {
            "name": env!("CARGO_PKG_NAME"),
            "title": "가족 포트폴리오",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": if transport == Transport::Stdio {
            format!("{INSTRUCTIONS}\n- 등록된 계좌의 잔고는 import_holdings_xlsx로 동기화할 수 있습니다. 먼저 dry_run: true로 확인하세요.")
        } else {
            INSTRUCTIONS.to_owned()
        },
    })
}

async fn tools_call(db: &DatabaseConnection, kb: Option<&Kb>, params: &Value, transport: Transport) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "params.name이 필요합니다".to_string()))?;
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v) => v.clone(),
    };
    match run_tool(db, kb, name, args, transport).await {
        None => Err((-32602, format!("Unknown tool: {name}"))),
        Some(Ok(value)) => Ok(json!({
            "content": [{ "type": "text", "text": value.to_string() }],
            "isError": false,
        })),
        // 도구 실행 오류는 모델이 읽고 고칠 수 있도록 isError 결과로 돌려준다.
        Some(Err(e)) => Ok(json!({
            "content": [{ "type": "text", "text": format!("오류: {e:#}") }],
            "isError": true,
        })),
    }
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).context("인자 형식이 올바르지 않습니다")
}

// ───────────────────────── 도구 구현 ─────────────────────────

#[derive(Deserialize)]
struct HistoryArgs {
    stock_id: Option<i64>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct StocksArgs {
    stocks: Vec<ops::StockInput>,
}

#[derive(Deserialize)]
struct IdsArgs {
    ids: Vec<i64>,
}

#[derive(Deserialize)]
struct AssetClassesArgs {
    asset_classes: Vec<ops::AssetClassInput>,
}

#[derive(Deserialize)]
struct SectorsArgs {
    sectors: Vec<ops::SectorInput>,
}

#[derive(Deserialize)]
struct SectorGroupsArgs {
    sector_groups: Vec<ops::SectorGroupInput>,
}

#[derive(Deserialize)]
struct ImportXlsxArgs {
    file_path: String,
    account_number: Option<String>,
    company: Option<String>,
    #[serde(default)]
    dry_run: bool,
    valuation_date: Option<String>,
}

/// MCP용 설정 변경 인자 (사실 데이터인 valuation_date는 제외)
#[derive(Deserialize)]
struct McpSettingsArgs {
    title: Option<String>,
    #[serde(default, deserialize_with = "ops::nullable")]
    strategy_revised_at: Option<Option<String>>,
    single_holding_max_weight: Option<f64>,
    holding_buy_stop_pp: Option<f64>,
    holding_rebalance_pp: Option<f64>,
    rebalance_band_pp: Option<f64>,
    notes: Option<String>,
}

/// None이면 알 수 없는 도구
async fn run_tool(db: &DatabaseConnection, kb: Option<&Kb>, name: &str, args: Value, transport: Transport) -> Option<Result<Value>> {
    Some(match name {
        "query_kb" => {
            async {
                let kb = kb.context("원격 KB 조회에는 인증된 MCP 연결이 필요합니다")?;
                kb.query(db, parse(args)?).await
            }
            .await
        }
        "list_etf_benchmarks" => Ok(json!({"benchmarks":crate::research::FUNDS})),
        "compare_sector_etf" => async { crate::research::compare(db, parse(args)?).await }.await,
        "preview_sector_allocation" | "apply_sector_allocation" => {
            async { crate::allocation_plan::run(db, parse(args)?, name == "apply_sector_allocation").await }.await
        }
        "get_portfolio_summary" => get_portfolio_summary(db).await,
        "list_stocks" => list_stocks(db, args).await,
        "list_holdings" => list_holdings(db, args).await,
        "get_strategy" => get_strategy(db).await,
        "get_sector_change_history" => get_sector_change_history(db, args).await,
        "list_accounts" => list_accounts(db).await,
        "upsert_stocks" => upsert_stocks(db, args).await,
        "delete_stocks" => delete_stocks(db, args).await,
        LOCAL_XLSX_TOOL if transport == Transport::Stdio => import_holdings_xlsx(db, args).await,
        "upsert_asset_classes" => upsert_asset_classes(db, args).await,
        "upsert_sectors" => upsert_sectors(db, args).await,
        "upsert_sector_groups" => upsert_sector_groups(db, args).await,
        "delete_strategy_items" => delete_strategy_items(db, args).await,
        "update_settings" => update_settings(db, args).await,
        _ => return None,
    })
}

async fn get_portfolio_summary(db: &DatabaseConnection) -> Result<Value> {
    Ok(serde_json::to_value(summary::compute(&model::load_portfolio(db).await?))?)
}

async fn list_stocks(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let filter: StockFilter = parse(args)?;
    let p = model::load_portfolio(db).await?;
    let views = summary::filter_stocks(summary::stock_views(&p), &filter);
    let held_count = views.iter().filter(|s| s.held).count();
    let unheld_count = views.len() - held_count;
    let total: f64 = views.iter().map(|s| s.value_krw).sum();
    Ok(json!({
        "count": views.len(),
        "held_count": held_count,
        "unheld_count": unheld_count,
        "total_value_krw": total,
        "stocks": views
    }))
}

async fn list_holdings(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let filter: HoldingFilter = parse(args)?;
    let p = model::load_portfolio(db).await?;
    let views = summary::filter_holdings(summary::holding_views(&p), &filter);
    let total: f64 = views.iter().map(|h| h.value_krw).sum();
    Ok(json!({ "count": views.len(), "total_value_krw": total, "holdings": views }))
}

async fn get_strategy(db: &DatabaseConnection) -> Result<Value> {
    Ok(serde_json::to_value(ops::strategy(db).await?)?)
}

async fn get_sector_change_history(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: HistoryArgs = parse(args)?;
    let limit = a.limit.unwrap_or(50).clamp(1, 500) as u64;
    Ok(json!({ "changes": model::load_sector_changes(db, a.stock_id, limit).await? }))
}

async fn list_accounts(db: &DatabaseConnection) -> Result<Value> {
    let (accounts, unassigned) = summary::account_views(&model::load_portfolio(db).await?);
    Ok(json!({ "accounts": accounts, "unassigned_account_value": unassigned }))
}

async fn upsert_stocks(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: StocksArgs = parse(args)?;
    let res = ops::upsert_stocks(db, a.stocks).await?;
    let p = model::load_portfolio(db).await?;
    let saved: Vec<_> = summary::stock_views(&p).into_iter().filter(|s| res.ids.contains(&s.id)).collect();
    Ok(json!({ "saved": saved, "warnings": res.warnings }))
}

async fn delete_stocks(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: IdsArgs = parse(args)?;
    Ok(json!({ "deleted": ops::delete_stocks(db, &a.ids).await? }))
}

async fn import_holdings_xlsx(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: ImportXlsxArgs = parse(args)?;
    let opts = crate::xlsx_import::ImportOptions {
        account_number: a.account_number.as_deref(),
        company: a.company.as_deref(),
        dry_run: a.dry_run,
        // MCP에서는 새 계좌 자동 생성을 허용하지 않는다 (계좌 등록은 REST API /api/accounts 전용)
        allow_new_account: false,
        valuation_date: a.valuation_date.as_deref(),
        fx_rates: None,
    };
    let res = crate::xlsx_import::import_file(db, std::path::Path::new(&a.file_path), &opts).await?;
    Ok(json!(res))
}

async fn upsert_asset_classes(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: AssetClassesArgs = parse(args)?;
    let warnings = ops::upsert_asset_classes(db, a.asset_classes).await?;
    Ok(json!({ "asset_classes": model::load_asset_classes(db).await?, "warnings": warnings }))
}

async fn upsert_sectors(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: SectorsArgs = parse(args)?;
    let warnings = ops::upsert_sectors(db, a.sectors).await?;
    Ok(json!({ "sectors": model::load_sectors(db).await?, "warnings": warnings }))
}

async fn upsert_sector_groups(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: SectorGroupsArgs = parse(args)?;
    ops::upsert_sector_groups(db, a.sector_groups).await?;
    Ok(json!({ "sector_groups": model::load_sector_groups(db).await? }))
}

async fn delete_strategy_items(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let deleted = ops::delete_strategy_items(db, parse(args)?).await?;
    Ok(json!({ "deleted": deleted, "warnings": ops::target_sum_warnings(db).await? }))
}

async fn update_settings(db: &DatabaseConnection, args: Value) -> Result<Value> {
    if args.get("valuation_date").is_some() {
        bail!("valuation_date는 사실 데이터이므로 update_settings로 수정할 수 없습니다. 시세·환율 API(/api/market-data) 또는 엑셀 임포트를 사용하세요");
    }
    let a: McpSettingsArgs = parse(args)?;
    let input = ops::SettingsInput {
        title: a.title,
        valuation_date: None,
        strategy_revised_at: a.strategy_revised_at,
        single_holding_max_weight: a.single_holding_max_weight,
        holding_buy_stop_pp: a.holding_buy_stop_pp,
        holding_rebalance_pp: a.holding_rebalance_pp,
        rebalance_band_pp: a.rebalance_band_pp,
        notes: a.notes,
    };
    Ok(json!({ "settings": ops::update_settings(db, input).await? }))
}

// ───────────────────────── 도구 정의 (tools/list) ─────────────────────────

fn read_only() -> Value {
    json!({ "readOnlyHint": true, "openWorldHint": false })
}

fn write(destructive: bool, idempotent: bool) -> Value {
    json!({ "readOnlyHint": false, "destructiveHint": destructive, "idempotentHint": idempotent, "openWorldHint": false })
}

fn tool_definitions(transport: Transport) -> Vec<Value> {
    let nullable_number = |desc: &str| json!({ "type": ["number", "null"], "description": desc });
    let nullable_string = |desc: &str| json!({ "type": ["string", "null"], "description": desc });
    let string_array = |desc: &str| json!({ "type": "array", "items": { "type": "string" }, "description": desc });

    let plan_properties = json!({
        "sector":{"type":"string","description":"등록된 주 섹터 이름"},
        "stocks":{"type":"array","minItems":1,"maxItems":200,"items":{
            "type":"object","additionalProperties":false,"required":["weight_in_sector"],
            "oneOf":[{"required":["id"],"not":{"anyOf":[{"required":["name"]},{"required":["symbol"]}]}},{"required":["symbol","name"],"not":{"required":["id"]}}],
            "properties":{"id":{"type":"integer"},"name":{"type":"string"},"symbol":{"type":"string"},
                "weight_in_sector":{"type":"number","minimum":0,"maximum":100,"description":"해당 섹터 내부의 목표 %"}}
        }}
    });
    let mut apply_properties = plan_properties.clone();
    apply_properties["preview_id"] = json!({"type":"string","description":"사용자가 검토한 변경안의 preview_id"});
    let external_read = json!({"readOnlyHint":true,"openWorldHint":true});
    let mut tools = vec![
        json!({"name":"query_kb","title":"KB증권 투자정보 조회",
            "description":"서버에 등록한 키로 KB증권을 조회한다. candidates는 국내 거래대금 상위 30개, company는 국내 기업개요, quote는 국내·해외 현재가, fx는 환율, domestic_balance 및 overseas_balance는 인증된 계좌 잔고 한 페이지. quote/company는 symbol 필수, 해외 현재가는 exchange도 지정한다. 연속 잔고는 응답의 다음키를 next_key로 전달한다. 원장에는 쓰지 않는다.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["kind"],"properties":{
                "kind":{"type":"string","enum":["candidates","company","quote","fx","domestic_balance","overseas_balance"]},
                "symbol":{"type":"string"},"exchange":{"type":"string","enum":["KRX","NAS","NYS","AMX","HKS","SHS","SZS","TSE","HSX","HNX"]},"next_key":{"type":"string","maxLength":512}
            }},"annotations":external_read}),
        json!({"name":"list_etf_benchmarks","title":"비교 ETF 목록","description":"지원하는 ETF의 투자 목적과 운용사 보유내역 출처를 읽고 섹터 설명과 유사한 ETF를 고른다.","inputSchema":{"type":"object","properties":{}},"annotations":read_only()}),
        json!({"name":"compare_sector_etf","title":"ETF와 섹터 구성 비교","description":"iShares의 공개 CSV를 조회해 섹터 안의 현재·목표 비중과 ETF 편입 비중을 비교한다. ETF에만 있는 종목도 반환한다. 기준일과 미매칭 항목을 확인하고 조정을 제안한다.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["sector","etf"],"properties":{"sector":{"type":"string"},"etf":{"type":"string","description":"벤치마크 코드 또는 iShares 미국 상품 페이지 HTTPS 주소"},"limit":{"type":"integer","minimum":1,"maximum":200},"offset":{"type":"integer","minimum":0}}},"annotations":external_read}),
        json!({"name":"preview_sector_allocation","title":"섹터 내 목표 변경 미리보기","description":"기존 종목은 id, 신규 종목은 name과 symbol을 지정한다. 섹터 내부 %를 전체 기준으로 환산하고 기존·신규 목표, 미배정 비중과 preview_id를 반환한다. 변경하지 않는 종목은 생략한다.",
            "inputSchema":{"type":"object","required":["sector","stocks"],"additionalProperties":false,"properties":plan_properties},"annotations":read_only()}),
        json!({"name":"apply_sector_allocation","title":"승인한 섹터 목표 적용","description":"사용자가 승인한 미리보기와 동일한 sector, stocks, preview_id를 받아 한 트랜잭션으로 반영한다. 미리보기 전제가 바뀌면 새 승인이 필요하다.",
            "inputSchema":{"type":"object","required":["sector","stocks","preview_id"],"additionalProperties":false,"properties":apply_properties},"annotations":write(false,false)}),
        json!({
            "name": "get_portfolio_summary",
            "title": "포트폴리오 현황 요약",
            "description": "현재 가족 포트폴리오 상태를 계산해 돌려준다: 총 평가액(KRW), 보유·모니터링 종목 수, 자산군별/주 섹터별 현재 비중 vs 목표 비중과 목표 금액·차액(gap_value>0이면 부족), 섹터 그룹 합산 점검, 소유자별·계좌별 금액, 보조 노출 태그 집계, 상위 10개 종목(여러 계좌의 같은 종목은 합산), 경고(alerts: critical/warning/info). status 값: ok | over | under | over_max.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only(),
        }),
        json!({
            "name": "list_stocks",
            "title": "모니터링·목표 종목 목록",
            "description": "포트폴리오에서 모니터링·관리하는 종목 전체를 조회한다(1종목 1행, 보유 종목 + 미보유 관심/목표 종목 모두 포함). 모든 계좌의 보유분을 합산한 평가액·비중과 목표 비중·목표 금액·차액(gap_value>0이면 부족)·보유 여부(held)·보유 계좌 수(holding_count)를 포함한다. 모든 필터는 선택이며 대소문자를 구분하지 않는다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "asset_class": { "type": "string", "description": "자산군 code로 필터 (equity, cash, gold, bond 등)" },
                    "sector": { "type": "string", "description": "주 섹터 이름으로 필터 (예: AI Infrastructure)" },
                    "held": { "type": "boolean", "description": "true=보유 중인 종목만, false=미보유 모니터링 종목만" },
                    "has_target": { "type": "boolean", "description": "true=목표 비중(target_weight)이 설정된 종목만, false=미설정 종목만" },
                    "query": { "type": "string", "description": "종목명·티커·메모·태그 부분 일치 검색" }
                }
            },
            "annotations": read_only(),
        }),
        json!({
            "name": "list_holdings",
            "title": "계좌별 보유 잔고 목록",
            "description": "실제 보유 잔고를 평가액 내림차순으로 조회한다(계좌별 한 행). 각 보유 행의 소속 종목(stock_id), 계좌, 보유 통화 평가액, 수량, 현재가, 매입단가, 손익, 수익률, 환율, KRW 환산액, 비중, 주 섹터, 태그를 포함한다. 모든 필터는 선택이며 대소문자를 구분하지 않는다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "stock_id": { "type": "integer", "description": "종목 id(stocks.id)로 필터" },
                    "asset_class": { "type": "string", "description": "자산군 code로 필터 (equity, cash, gold, bond 등)" },
                    "sector": { "type": "string", "description": "주 섹터 이름으로 필터 (예: AI Infrastructure)" },
                    "owner": { "type": "string", "description": "소유자로 필터 (예: 본인, 배우자)" },
                    "account_id": { "type": "integer", "description": "계좌 id로 필터 (list_accounts)" },
                    "account_type": { "type": "string", "description": "계좌 종류로 필터: general(종합), isa(ISA), pension_savings(연금저축), cma(CMA), gold(금거래). 한글 이름도 가능" },
                    "query": { "type": "string", "description": "종목명·티커·메모 부분 일치 검색" }
                }
            },
            "annotations": read_only(),
        }),
        json!({
            "name": "get_strategy",
            "title": "자산배분 전략 조회",
            "description": "목표 설정을 조회한다: 자산군 목표(가족 전체 대비 %), 주 섹터 목표(주식 위험자산 내부 %, max_weight=점검 상한), 섹터 그룹(합산 목표/상한), 환율, 종목 한도 규칙과 전략 원칙 메모(settings.notes, markdown). 투자 조언 전에 notes의 원칙을 확인할 것.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only(),
        }),
        json!({
            "name": "get_sector_change_history",
            "title": "주 섹터 변경 이력",
            "description": "종목의 주 섹터 변경 이력(날짜, 이전/이후 섹터, 사유)을 최신순으로 조회한다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "stock_id": { "type": "integer", "description": "특정 종목 id(stocks.id)만 조회" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "최대 건수 (기본 50)" }
                }
            },
            "annotations": read_only(),
        }),
        json!({
            "name": "list_accounts",
            "title": "증권 계좌 목록",
            "description": "등록된 증권 계좌(증권회사, 계좌번호, 계좌 종류)와 계좌별 보유 행 수·평가액(KRW)·포트폴리오 전체 비중을 평가액 내림차순으로 조회한다. 계좌가 지정되지 않은 금액은 unassigned_account_value.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only(),
        }),
        json!({
            "name": "upsert_stocks",
            "title": "모니터링·목표 종목 추가/수정",
            "description": "모니터링·목표 관리 종목(1종목 1행)을 추가하거나 분류·목표·메타데이터를 수정한다(여러 건을 한 트랜잭션으로 처리, 하나라도 실패하면 전체 롤백). 아직 보유하지 않은 관심·매수 후보 종목을 등록해 목표 비중을 설정하거나, 기존 보유 종목의 자산군·주 섹터·목표 비중·보조 노출·전략 태그·메모를 수정하는 데 사용한다. 보유 수량·가격·평가액·계좌 같은 잔고 팩트는 변경하지 않는다. id가 있으면 해당 종목의 전달된 필드만 수정하고, 없으면 symbol 또는 name으로 기존 종목을 찾아 수정하거나 새 모니터링 종목(보유 0)을 만든다. null을 보내면 해당 선택 필드를 비운다. 기존 종목의 주 섹터를 바꾸면 sector_change_reason이 필수이며 이력에 남는다.",
            "inputSchema": {
                "type": "object",
                "required": ["stocks"],
                "properties": {
                    "stocks": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer", "description": "수정할 종목 id(stocks.id). 생략하면 symbol/name으로 매칭하거나 새 종목 생성" },
                                "name": { "type": "string", "description": "종목명 (새 종목 필수)" },
                                "symbol": nullable_string("티커 (예: NVDA, TSM, 005930.KS, 7974.T). 대문자로 저장되며 엑셀 임포트·시세 갱신 매칭 키로 사용"),
                                "asset_class": { "type": "string", "description": "자산군 code (새 종목 필수): equity=주식 위험자산, cash=현금, gold=금, bond=채권 등" },
                                "sector": nullable_string("주 섹터 이름 (asset_class=equity만). get_strategy의 sectors 중 하나"),
                                "target_weight": nullable_number("종목 목표 비중 (가족 전체 대비 %, 0~100). 미보유 종목도 목표 금액·부족액 계산에 사용"),
                                "exposures": string_array("보조 노출 태그 (예: Cloud Infrastructure). 전달 시 전체 교체"),
                                "strategy_tags": string_array("전략 태그 (예: Income / Covered Call). 전달 시 전체 교체"),
                                "note": nullable_string("분류 이유·투자 논리·모니터링 메모"),
                                "sector_change_reason": { "type": "string", "description": "기존 종목의 주 섹터를 바꿀 때 필수인 변경 사유" }
                            }
                        }
                    }
                }
            },
            "annotations": write(false, true),
        }),
        json!({
            "name": "delete_stocks",
            "title": "모니터링 종목 삭제",
            "description": "모니터링·목표 종목을 id(stocks.id)로 삭제한다. 연결된 보유 주식이 0일 때만 성공하며, 보유 잔고가 남아 있는 종목은 삭제할 수 없다. 섹터 변경 이력은 보존된다.",
            "inputSchema": {
                "type": "object",
                "required": ["ids"],
                "properties": { "ids": { "type": "array", "items": { "type": "integer" }, "minItems": 1 } }
            },
            "annotations": write(true, true),
        }),
        json!({
            "name": LOCAL_XLSX_TOOL,
            "title": "증권사 엑셀(XLSX) 잔고 동기화",
            "description": "증권사에서 내려받은 보유주식 엑셀(.xlsx) 파일(KB증권, 메리츠증권, 미래에셋증권, 삼성증권, 신한투자증권 및 일반 서식)을 파싱하여 이미 등록된 계좌의 보유 잔고를 동기화한다. 파일에 없는 기존 보유 행은 삭제되지만 소속 종목(stocks)의 분류·목표·메모는 유지된다. 새 계좌 자동 생성은 허용되지 않으므로 먼저 list_accounts로 등록된 계좌를 확인해야 한다(미래에셋·신한처럼 파일에 계좌번호가 없으면 account_number 필수). 실제 반영 전에 dry_run: true로 변경 내역을 미리 확인하는 것을 권장한다.",
            "inputSchema": {
                "type": "object",
                "required": ["file_path"],
                "properties": {
                    "file_path": { "type": "string", "description": "가져올 엑셀(.xlsx) 파일의 경로" },
                    "account_number": { "type": "string", "description": "선택사항. 파일 내에 계좌번호가 없을 때 지정할 등록 계좌번호 (list_accounts 참고)" },
                    "company": { "type": "string", "description": "선택사항. 증권사 이름" },
                    "dry_run": { "type": "boolean", "description": "true이면 DB를 변경하지 않고 신규/갱신/삭제 예정 요약만 반환 (기본 false)" },
                    "valuation_date": { "type": "string", "description": "선택사항. 평가 기준일 YYYY-MM-DD (생략하면 오늘 날짜로 갱신)" }
                }
            },
            "annotations": write(true, true),
        }),
        json!({
            "name": "upsert_asset_classes",
            "title": "자산군 목표 설정",
            "description": "Level 1 자산군의 목표 비중(가족 전체 대비 %)을 설정하거나 새 자산군을 추가한다. code가 없으면 생성(name 필요). 목표 합계가 100%가 아니면 warnings로 알려준다(저장은 됨). equity는 주 섹터를 가지는 주식 위험자산이다.",
            "inputSchema": {
                "type": "object",
                "required": ["asset_classes"],
                "properties": {
                    "asset_classes": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "required": ["code"],
                            "properties": {
                                "code": { "type": "string", "description": "equity, cash, gold, bond 또는 새 코드(영문 소문자)" },
                                "name": { "type": "string", "description": "표시 이름 (새 자산군 필수)" },
                                "target_weight": { "type": "number", "minimum": 0, "maximum": 100 },
                                "tolerance_pp": nullable_number("허용 범위(%p). null이면 settings.rebalance_band_pp 사용"),
                                "sort_order": { "type": "integer" }
                            }
                        }
                    }
                }
            },
            "annotations": write(false, true),
        }),
        json!({
            "name": "upsert_sectors",
            "title": "주 섹터 목표 설정",
            "description": "Level 2 주 섹터의 목표 비중(주식 위험자산 내부 %)·점검 상한·설명을 설정하거나 새 섹터를 만든다. name으로 기존 섹터를 찾고(대소문자 무시), 없으면 생성한다. 이름 변경은 new_name. 목표 합계가 100%가 아니면 warnings로 알려준다(저장은 됨).",
            "inputSchema": {
                "type": "object",
                "required": ["sectors"],
                "properties": {
                    "sectors": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "required": ["name"],
                            "properties": {
                                "name": { "type": "string" },
                                "new_name": { "type": "string" },
                                "description": { "type": "string" },
                                "target_weight": { "type": "number", "minimum": 0, "maximum": 100, "description": "위험자산 내 목표(%)" },
                                "max_weight": nullable_number("위험자산 내 점검 상한(%)"),
                                "tolerance_pp": nullable_number("허용 범위(%p). null이면 기본값"),
                                "sort_order": { "type": "integer" }
                            }
                        }
                    }
                }
            },
            "annotations": write(false, true),
        }),
        json!({
            "name": "upsert_sector_groups",
            "title": "섹터 그룹 설정",
            "description": "여러 주 섹터의 합산 비중을 점검하는 그룹을 만들거나 수정한다 (예: AI 합산 상한 51%, 에너지·전력·원자력 목표 12%/상한 15%). sectors를 전달하면 구성 섹터를 전체 교체한다.",
            "inputSchema": {
                "type": "object",
                "required": ["sector_groups"],
                "properties": {
                    "sector_groups": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "required": ["name"],
                            "properties": {
                                "name": { "type": "string" },
                                "new_name": { "type": "string" },
                                "description": { "type": "string" },
                                "sectors": string_array("구성 섹터 이름 목록 (새 그룹 필수)"),
                                "target_weight": nullable_number("위험자산 내 합산 목표(%)"),
                                "max_weight": nullable_number("위험자산 내 합산 점검 상한(%)")
                            }
                        }
                    }
                }
            },
            "annotations": write(false, true),
        }),
        json!({
            "name": "delete_strategy_items",
            "title": "전략 항목 삭제",
            "description": "자산군·주 섹터·섹터 그룹을 삭제한다. 종목(stocks)이 배정된 자산군/섹터는 삭제할 수 없으므로 먼저 upsert_stocks로 종목을 옮겨야 한다. equity 자산군은 삭제할 수 없다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "asset_classes": string_array("삭제할 자산군 code"),
                    "sectors": string_array("삭제할 주 섹터 이름"),
                    "sector_groups": string_array("삭제할 섹터 그룹 이름")
                }
            },
            "annotations": write(true, true),
        }),
        json!({
            "name": "update_settings",
            "title": "포트폴리오 전략 설정 변경",
            "description": "포트폴리오 제목, 전략 개정일, 종목 한도 규칙, 기본 허용 범위, 전략 원칙 메모(notes, markdown 전체 교체)를 수정한다. 전달한 필드만 바뀐다. 평가 기준일(valuation_date)은 시세 API 또는 엑셀 임포트로 관리되므로 여기서는 수정할 수 없다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "strategy_revised_at": nullable_string("자산배분 전략 개정일 YYYY-MM-DD"),
                    "single_holding_max_weight": { "type": "number", "minimum": 0, "maximum": 100, "description": "단일 종목 가족 전체 비중 상한(%)" },
                    "holding_buy_stop_pp": { "type": "number", "minimum": 0, "maximum": 100, "description": "종목 목표 대비 초과 시 신규 매수 중단 검토 기준(%p)" },
                    "holding_rebalance_pp": { "type": "number", "minimum": 0, "maximum": 100, "description": "종목 목표 대비 초과 시 리밸런싱 검토 기준(%p)" },
                    "rebalance_band_pp": { "type": "number", "minimum": 0, "maximum": 100, "description": "자산군·섹터 기본 허용 범위(%p)" },
                    "notes": { "type": "string", "description": "전략 원칙·점검 규칙 (markdown, 전체 교체)" }
                }
            },
            "annotations": write(false, true),
        }),
    ];
    if let Transport::Http { oauth } = transport {
        tools.retain(|tool| tool["name"] != LOCAL_XLSX_TOOL);
        if oauth {
            let schemes = json!([{ "type": "oauth2", "scopes": [crate::mcp_oauth::SCOPE] }]);
            for tool in &mut tools {
                tool["securitySchemes"] = schemes.clone();
                tool["_meta"]["securitySchemes"] = schemes.clone();
            }
        }
    }
    tools
}

// ───────────────────────── stdio 전송 ─────────────────────────

/// 표준 입력에서 줄 단위 JSON-RPC 메시지를 읽고 표준 출력으로 응답한다.
/// stdout에는 MCP 메시지만 써야 하므로 로그는 stderr로 보낸다.
pub async fn run_stdio(db: &DatabaseConnection, kb: &Kb) -> Result<()> {
    eprintln!("[stock-portfolio] MCP stdio 서버 시작");
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await.context("stdin 읽기 실패")? {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = handle_raw(db, Some(kb), &line, Transport::Stdio).await {
            stdout.write_all(response.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn rpc(db: &DatabaseConnection, req: Value) -> Value {
        let raw = handle_raw(db, None, &req.to_string(), Transport::Stdio).await.expect("응답 필요");
        serde_json::from_str(&raw).unwrap()
    }

    #[tokio::test]
    async fn mcp_exposes_only_allowed_tools_and_enforces_stock_delete_and_valuation_date_rules() {
        static CTR: AtomicUsize = AtomicUsize::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("stock_portfolio_mcp_test_{}_{n}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = crate::db::connect(&path).await.unwrap();
        crate::seed::seed_example(&db, true).await.unwrap();

        // 1) tools/list 검증: 팩트 쓰기 도구 5개는 없어야 하고 stocks 도구 3개는 있어야 함
        let list = rpc(&db, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await;
        let names: Vec<String> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names.len(), 19);
        for removed in ["upsert_accounts", "delete_accounts", "update_market_data", "upsert_holdings", "delete_holdings"] {
            assert!(!names.contains(&removed.to_string()), "제거되어야 할 도구가 남아 있음: {removed}");
            let res = rpc(
                &db,
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": removed, "arguments": {} } }),
            )
            .await;
            assert_eq!(res["error"]["code"], -32602);
        }
        for present in ["list_stocks", "upsert_stocks", "delete_stocks", "import_holdings_xlsx"] {
            assert!(names.contains(&present.to_string()), "필수 도구가 없음: {present}");
        }

        // 2) update_settings에서 valuation_date 수정은 차단되어야 함
        let bad_settings = rpc(
            &db,
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "update_settings", "arguments": { "valuation_date": "2026-12-01" } }
            }),
        )
        .await;
        assert_eq!(bad_settings["result"]["isError"], true);
        assert!(bad_settings["result"]["content"][0]["text"].as_str().unwrap().contains("valuation_date"));

        // 3) 미보유 모니터링 종목 추가 → list_stocks(held=false) 확인 → 삭제 성공
        let add = rpc(
            &db,
            json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": {
                    "name": "upsert_stocks",
                    "arguments": {
                        "stocks": [{
                            "name": "TSMC",
                            "symbol": "TSM",
                            "asset_class": "equity",
                            "sector": "AI Infrastructure",
                            "target_weight": 4.0,
                            "note": "모니터링 후보"
                        }]
                    }
                }
            }),
        )
        .await;
        assert_eq!(add["result"]["isError"], false);
        let add_payload: Value = serde_json::from_str(add["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let tsm_id = add_payload["saved"][0]["id"].as_i64().unwrap();
        assert_eq!(add_payload["saved"][0]["held"], false);
        assert_eq!(add_payload["saved"][0]["target_weight"], 4.0);
        assert!(add_payload["saved"][0]["gap_value"].as_f64().unwrap() > 0.0);

        let unheld = rpc(
            &db,
            json!({
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": { "name": "list_stocks", "arguments": { "held": false } }
            }),
        )
        .await;
        let unheld_payload: Value = serde_json::from_str(unheld["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(unheld_payload["count"], 1);
        assert_eq!(unheld_payload["stocks"][0]["symbol"], "TSM");

        // 보유 중인 종목(NVIDIA)은 delete_stocks 거부
        let nvda = model::load_stocks(&db).await.unwrap().into_iter().find(|s| s.symbol.as_deref() == Some("NVDA")).unwrap();
        let del_held = rpc(
            &db,
            json!({
                "jsonrpc": "2.0", "id": 6, "method": "tools/call",
                "params": { "name": "delete_stocks", "arguments": { "ids": [nvda.id] } }
            }),
        )
        .await;
        assert_eq!(del_held["result"]["isError"], true);

        // 미보유 종목(TSM)은 delete_stocks 성공
        let del_unheld = rpc(
            &db,
            json!({
                "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                "params": { "name": "delete_stocks", "arguments": { "ids": [tsm_id] } }
            }),
        )
        .await;
        assert_eq!(del_unheld["result"]["isError"], false);

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
