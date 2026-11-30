//! MCP(Model Context Protocol) 서버 — JSON-RPC 2.0 메시지 처리.
//!
//! 전송 계층과 무관한 `handle_raw`를 두고, 두 가지 전송으로 노출한다.
//!   - Streamable HTTP: Rocket `POST /mcp` (web.rs) — 요청마다 application/json 단일 응답
//!   - stdio: `stock-portfolio mcp` — 줄 단위 JSON-RPC (Claude Desktop 등 로컬 클라이언트용)
//!
//! 도구(tools)만 제공한다. 실제 매매·주문 기능은 없다.

use anyhow::{Context, Result};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::summary::{self, HoldingFilter};
use crate::{model, ops};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "가족 투자 포트폴리오의 보유 종목·평가액·현재 비중·목표 비중을 저장하고 조회/수정하는 서버입니다. \
실제 매매·주문 기능은 없습니다.\n\
- 금액은 원화(KRW) 환산 기준, 비중은 % 단위(0~100)입니다.\n\
- 3단계 구조: 자산군(가족 전체 대비 목표) → 주 섹터(주식 위험자산 내부 목표) → 개별 종목 한도.\n\
- 주식 종목은 주 섹터 하나에만 속하고, 다른 사업 노출은 exposures 태그로만 기록합니다(중복 합산 금지).\n\
- 보유 종목은 증권 계좌별로 한 행입니다. 같은 종목을 여러 계좌에 보유하면 계좌마다 행을 만들고(account_id), \
단일 종목 한도·종목 목표 점검과 상위 종목은 티커(없으면 종목명)가 같은 행을 합산해 계산합니다.\n\
- 전략 원칙과 점검 규칙은 get_strategy 결과의 settings.notes에 있으니 조언 전에 확인하세요.\n\
- 정기 재평가: update_market_data(환율·가격·평가 기준일). 종목 추가/수정: upsert_holdings. 계좌: list_accounts / upsert_accounts. \
목표 변경: upsert_asset_classes / upsert_sectors.";

// ───────────────────────── JSON-RPC ─────────────────────────

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// 원문 메시지 하나(또는 배치)를 처리한다. 응답할 것이 없으면(알림 등) None.
pub async fn handle_raw(db: &DatabaseConnection, raw: &str) -> Option<String> {
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => return Some(error_response(Value::Null, -32700, &format!("Parse error: {e}")).to_string()),
    };
    let out = match parsed {
        Value::Array(items) if items.is_empty() => Some(error_response(Value::Null, -32600, "Invalid Request: empty batch")),
        Value::Array(items) => {
            let mut responses = Vec::new();
            for item in items {
                if let Some(r) = handle_message(db, item).await {
                    responses.push(r);
                }
            }
            (!responses.is_empty()).then_some(Value::Array(responses))
        }
        single => handle_message(db, single).await,
    };
    out.map(|v| v.to_string())
}

async fn handle_message(db: &DatabaseConnection, msg: Value) -> Option<Value> {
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
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => tools_call(db, &params).await,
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

fn initialize(params: &Value) -> Value {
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
        "instructions": INSTRUCTIONS,
    })
}

async fn tools_call(db: &DatabaseConnection, params: &Value) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((-32602, "params.name이 필요합니다".to_string()))?;
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v) => v.clone(),
    };
    match run_tool(db, name, args).await {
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
    holding_id: Option<i64>,
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct HoldingsArgs {
    holdings: Vec<ops::HoldingInput>,
}

#[derive(Deserialize)]
struct IdsArgs {
    ids: Vec<i64>,
}

#[derive(Deserialize)]
struct AccountsArgs {
    accounts: Vec<ops::AccountInput>,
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

/// None이면 알 수 없는 도구
async fn run_tool(db: &DatabaseConnection, name: &str, args: Value) -> Option<Result<Value>> {
    Some(match name {
        "get_portfolio_summary" => get_portfolio_summary(db).await,
        "list_holdings" => list_holdings(db, args).await,
        "get_strategy" => get_strategy(db).await,
        "get_sector_change_history" => get_sector_change_history(db, args).await,
        "list_accounts" => list_accounts(db).await,
        "upsert_holdings" => upsert_holdings(db, args).await,
        "delete_holdings" => delete_holdings(db, args).await,
        "upsert_accounts" => upsert_accounts(db, args).await,
        "delete_accounts" => delete_accounts(db, args).await,
        "import_holdings_xlsx" => import_holdings_xlsx(db, args).await,
        "update_market_data" => update_market_data(db, args).await,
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
    Ok(json!({ "changes": model::load_sector_changes(db, a.holding_id, limit).await? }))
}

async fn upsert_holdings(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: HoldingsArgs = parse(args)?;
    let res = ops::upsert_holdings(db, a.holdings).await?;
    let p = model::load_portfolio(db).await?;
    let saved: Vec<_> = summary::holding_views(&p).into_iter().filter(|h| res.ids.contains(&h.id)).collect();
    Ok(json!({ "saved": saved, "warnings": res.warnings }))
}

async fn delete_holdings(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: IdsArgs = parse(args)?;
    Ok(json!({ "deleted": ops::delete_holdings(db, &a.ids).await? }))
}

async fn list_accounts(db: &DatabaseConnection) -> Result<Value> {
    let (accounts, unassigned) = summary::account_views(&model::load_portfolio(db).await?);
    Ok(json!({ "accounts": accounts, "unassigned_account_value": unassigned }))
}

async fn upsert_accounts(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: AccountsArgs = parse(args)?;
    let ids = ops::upsert_accounts(db, a.accounts).await?;
    let (accounts, _) = summary::account_views(&model::load_portfolio(db).await?);
    let saved: Vec<_> = accounts.into_iter().filter(|v| ids.contains(&v.account.id)).collect();
    Ok(json!({ "saved": saved }))
}

async fn delete_accounts(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: IdsArgs = parse(args)?;
    Ok(json!({ "deleted": ops::delete_accounts(db, &a.ids).await? }))
}

#[derive(Deserialize)]
struct ImportXlsxArgs {
    file_path: String,
    account_number: Option<String>,
    company: Option<String>,
}

async fn import_holdings_xlsx(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let a: ImportXlsxArgs = parse(args)?;
    let res = crate::xlsx_import::import_file(
        db,
        std::path::Path::new(&a.file_path),
        a.account_number.as_deref(),
        a.company.as_deref(),
    )
    .await?;
    Ok(json!(res))
}

async fn update_market_data(db: &DatabaseConnection, args: Value) -> Result<Value> {
    let res = ops::update_market_data(db, parse(args)?).await?;
    let s = summary::compute(&model::load_portfolio(db).await?);
    Ok(json!({ "result": res, "total_value_krw": s.total_value }))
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
    Ok(json!({ "settings": ops::update_settings(db, parse(args)?).await? }))
}

// ───────────────────────── 도구 정의 (tools/list) ─────────────────────────

fn read_only() -> Value {
    json!({ "readOnlyHint": true, "openWorldHint": false })
}

fn write(destructive: bool, idempotent: bool) -> Value {
    json!({ "readOnlyHint": false, "destructiveHint": destructive, "idempotentHint": idempotent, "openWorldHint": false })
}

fn tool_definitions() -> Value {
    let nullable_number = |desc: &str| json!({ "type": ["number", "null"], "description": desc });
    let nullable_string = |desc: &str| json!({ "type": ["string", "null"], "description": desc });
    let string_array = |desc: &str| json!({ "type": "array", "items": { "type": "string" }, "description": desc });

    Value::Array(vec![
        json!({
            "name": "get_portfolio_summary",
            "title": "포트폴리오 현황 요약",
            "description": "현재 가족 포트폴리오 상태를 계산해 돌려준다: 총 평가액(KRW), 자산군별/주 섹터별 현재 비중 vs 목표 비중과 목표 금액·차액(gap_value>0이면 부족), 섹터 그룹 합산 점검, 소유자별·계좌별 금액, 보조 노출 태그 집계, 상위 10개 종목(여러 계좌의 같은 종목은 합산), 경고(alerts: critical/warning/info). status 값: ok | over | under | over_max.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only(),
        }),
        json!({
            "name": "list_holdings",
            "title": "보유 종목 목록",
            "description": "보유 종목을 평가액 내림차순으로 조회한다(계좌별 한 행). 각 종목의 계좌, 보유 통화 평가액, 환율, KRW 환산액, 가족 전체 비중, 위험자산 내 비중, 주 섹터, 보조 노출·전략 태그, 메모를 포함한다. 모든 필터는 선택이며 대소문자를 구분하지 않는다.",
            "inputSchema": {
                "type": "object",
                "properties": {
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
                    "holding_id": { "type": "integer", "description": "특정 종목 id만 조회" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "최대 건수 (기본 50)" }
                }
            },
            "annotations": read_only(),
        }),
        json!({
            "name": "list_accounts",
            "title": "증권 계좌 목록",
            "description": "등록된 증권 계좌(증권회사, 계좌번호, 계좌 종류)와 계좌별 종목 수·평가액(KRW)·가족 전체 비중을 평가액 내림차순으로 조회한다. 계좌가 지정되지 않은 종목 금액은 unassigned_account_value. upsert_holdings의 account_id는 여기의 id를 쓴다.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": read_only(),
        }),
        json!({
            "name": "upsert_holdings",
            "title": "종목 추가/수정",
            "description": "보유 종목을 추가하거나 수정한다(여러 건을 한 트랜잭션으로 처리, 하나라도 실패하면 전체 롤백). 종목은 계좌별로 한 행이다: 같은 종목을 여러 계좌에 보유하면 계좌마다 따로 만들고 티커(symbol)를 같게 넣는다(종목 한도 점검 시 합산). id가 있으면 해당 종목의 전달된 필드만 수정하고, 없으면 새로 만든다. 평가액 규칙: quantity와 price가 모두 있으면 market_value = quantity × price로 자동 계산, 아니면 market_value(보유 통화 기준)를 직접 사용. KRW 환산은 환율표로 계산된다. null을 보내면 해당 선택 필드를 비운다. 기존 종목의 주 섹터를 바꾸면 sector_change_reason이 필수이며 이력에 남는다.",
            "inputSchema": {
                "type": "object",
                "required": ["holdings"],
                "properties": {
                    "holdings": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer", "description": "수정할 종목 id. 생략하면 새 종목 생성" },
                                "name": { "type": "string", "description": "종목명 (새 종목 필수)" },
                                "symbol": nullable_string("티커 (예: NVDA, 005930.KS, 7974.T). update_market_data에서 가격 매칭에 사용"),
                                "owner": { "type": "string", "description": "소유자 (예: 본인, 배우자). 새 종목 기본값 '가족'" },
                                "account_id": { "type": ["integer", "null"], "description": "보유 계좌 id (list_accounts). null = 계좌 미지정(은행 예금·실물 금 등). 새 종목 기본값 null" },
                                "asset_class": { "type": "string", "description": "자산군 code (새 종목 필수): equity=주식 위험자산, cash=현금, gold=금, bond=채권 등" },
                                "sector": nullable_string("주 섹터 이름 (asset_class=equity만). get_strategy의 sectors 중 하나"),
                                "currency": { "type": "string", "description": "보유 통화 (KRW, USD, JPY 등, 환율 등록 필요). 새 종목 기본 KRW" },
                                "quantity": nullable_number("보유 수량"),
                                "price": nullable_number("보유 통화 기준 1단위 가격"),
                                "market_value": { "type": "number", "description": "보유 통화 기준 평가액. quantity·price를 모를 때 사용" },
                                "target_weight": nullable_number("종목 목표 비중 (가족 전체 대비 %). 같은 종목의 여러 계좌 행에 넣으면 합산해 점검하므로, 종목 전체 목표는 한 행에만 넣는다"),
                                "exposures": string_array("보조 노출 태그 (예: Cloud Infrastructure). 전달 시 전체 교체"),
                                "strategy_tags": string_array("전략 태그 (예: Income / Covered Call). 전달 시 전체 교체"),
                                "note": nullable_string("분류 이유·메모"),
                                "cost_basis": nullable_number("보유 통화 기준 매입단가"),
                                "purchase_amount": nullable_number("보유 통화 기준 매입금액"),
                                "unrealized_gain": nullable_number("보유 통화 기준 평가손익"),
                                "return_rate": nullable_number("수익률(%)"),
                                "sector_change_reason": { "type": "string", "description": "기존 종목의 주 섹터를 바꿀 때 필수인 변경 사유" }
                            }
                        }
                    }
                }
            },
            "annotations": write(false, false),
        }),
        json!({
            "name": "delete_holdings",
            "title": "종목 삭제",
            "description": "보유 종목을 id로 삭제한다 (전량 매도·이관 등으로 더 이상 보유하지 않을 때). 섹터 변경 이력은 보존된다.",
            "inputSchema": {
                "type": "object",
                "required": ["ids"],
                "properties": { "ids": { "type": "array", "items": { "type": "integer" }, "minItems": 1 } }
            },
            "annotations": write(true, true),
        }),
        json!({
            "name": "upsert_accounts",
            "title": "증권 계좌 추가/수정",
            "description": "증권 계좌를 추가하거나 수정한다(한 트랜잭션). id가 있으면 그 계좌의 전달된 필드만 수정한다. id가 없으면 company+account_number가 같은 계좌(대소문자·하이픈 무시)를 수정하고, 없으면 새로 만든다(company, account_number, account_type 필수).",
            "inputSchema": {
                "type": "object",
                "required": ["accounts"],
                "properties": {
                    "accounts": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer", "description": "수정할 계좌 id" },
                                "company": { "type": "string", "description": "증권회사 (예: 미래에셋증권, 키움증권)" },
                                "account_number": { "type": "string", "description": "계좌번호 (입력한 형식 그대로 저장, 예: 123-45-678901)" },
                                "account_type": {
                                    "type": "string",
                                    "description": "계좌 종류: general(종합), isa(ISA), pension_savings(연금저축), cma(CMA), gold(금거래). 한글 이름도 가능"
                                }
                            }
                        }
                    }
                }
            },
            "annotations": write(false, true),
        }),
        json!({
            "name": "delete_accounts",
            "title": "증권 계좌 삭제",
            "description": "증권 계좌를 id로 삭제한다. 종목이 남아 있는 계좌는 삭제할 수 없으므로 먼저 upsert_holdings로 종목의 account_id를 바꾸거나 null로 비운다.",
            "inputSchema": {
                "type": "object",
                "required": ["ids"],
                "properties": { "ids": { "type": "array", "items": { "type": "integer" }, "minItems": 1 } }
            },
            "annotations": write(true, true),
        }),
        json!({
            "name": "import_holdings_xlsx",
            "title": "증권사 엑셀(XLSX) 잔고 가져오기",
            "description": "증권사별 export 엑셀(.xlsx) 파일(KB증권, 메리츠증권, 미래에셋증권, 삼성증권, 신한투자증권 및 일반 서식)의 서식을 자동 인식하여 계좌 및 보유 종목을 가져온다. 계좌번호가 같은 계좌의 기존 보유 내역이 있으면 덮어쓰며, 엑셀 파일에 없는 종목은 삭제한다.",
            "inputSchema": {
                "type": "object",
                "required": ["file_path"],
                "properties": {
                    "file_path": { "type": "string", "description": "가져올 엑셀(.xlsx) 파일의 경로" },
                    "account_number": { "type": "string", "description": "선택사항. 엑셀 파일 내에 계좌번호가 없을 때 사용할 계좌번호 (예: 미래에셋, 신한)" },
                    "company": { "type": "string", "description": "선택사항. 증권사 이름" }
                }
            },
            "annotations": write(true, true),
        }),
        json!({
            "name": "update_market_data",
            "title": "시세·환율 재평가",
            "description": "정기 재평가용. 환율(1 단위당 KRW), 종목 가격, 평가 기준일을 한 번에 갱신한다. 가격은 id 또는 symbol로 지정하며 symbol은 같은 티커의 모든 종목(예: 여러 계좌·본인·배우자 보유분)에 적용된다. 수량(quantity)이 등록된 종목만 market_value = quantity × price로 재평가되고, 수량이 없는 종목은 skipped로 보고된다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "valuation_date": { "type": "string", "description": "평가 기준일 YYYY-MM-DD" },
                    "fx_rates": {
                        "type": "object",
                        "additionalProperties": { "type": "number", "exclusiveMinimum": 0 },
                        "description": "통화별 KRW 환율. 예: {\"USD\": 1363.66, \"JPY\": 8.60}"
                    },
                    "prices": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["price"],
                            "properties": {
                                "id": { "type": "integer" },
                                "symbol": { "type": "string" },
                                "price": { "type": "number", "minimum": 0, "description": "보유 통화 기준 가격" }
                            }
                        }
                    }
                }
            },
            "annotations": write(false, true),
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
            "description": "자산군·주 섹터·섹터 그룹을 삭제한다. 종목이 배정된 자산군/섹터는 삭제할 수 없으므로 먼저 upsert_holdings로 종목을 옮겨야 한다. equity 자산군은 삭제할 수 없다.",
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
            "title": "포트폴리오 설정 변경",
            "description": "포트폴리오 제목, 평가 기준일, 전략 개정일, 종목 한도 규칙, 기본 허용 범위, 전략 원칙 메모(notes, markdown 전체 교체)를 수정한다. 전달한 필드만 바뀐다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "valuation_date": nullable_string("평가 기준일 YYYY-MM-DD"),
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
    ])
}

// ───────────────────────── stdio 전송 ─────────────────────────

/// 표준 입력에서 줄 단위 JSON-RPC 메시지를 읽고 표준 출력으로 응답한다.
/// stdout에는 MCP 메시지만 써야 하므로 로그는 stderr로 보낸다.
pub async fn run_stdio(db: &DatabaseConnection) -> Result<()> {
    eprintln!("[stock-portfolio] MCP stdio 서버 시작");
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await.context("stdin 읽기 실패")? {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = handle_raw(db, &line).await {
            stdout.write_all(response.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}
