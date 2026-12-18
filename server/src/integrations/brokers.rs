//! 증권사 스냅샷을 계좌별로 검증한 후 원장에 적용한다.
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

use super::{
    Fields, kst,
    market::{Prices, holding_price, kb_domestic_price, number, remember_holding_prices},
    sealed_credentials, worker,
};
use crate::{
    family::Store,
    kb::Inquiry,
    model::{self, AccountType},
    ops,
    xlsx_import::{self, BrokerFormat, ImportOptions, ParsedAccountData, ParsedHolding, SnapshotTime},
};

pub(super) fn account_key(value: &str) -> Option<String> {
    let value = value.trim();
    if !value
        .bytes()
        .all(|c| c.is_ascii_digit() || c == b'-' || c == b' ')
    {
        return None;
    }
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    (digits.len() >= 6 && digits.len() <= 24 && digits.bytes().any(|d| d != b'0')).then_some(digits)
}

fn string<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn symbol(code: &str) -> String {
    if code.len() == 12 && code.starts_with("KR7") && code.is_ascii() {
        code[3..9].to_ascii_uppercase()
    } else {
        code.to_ascii_uppercase()
    }
}

fn currency_name(name: &str) -> Option<&str> {
    match name {
        "미국" | "미국달러" | "미국 달러" | "미국USD" => Some("USD"),
        "일본" | "일본엔" | "일본 엔" | "일본JPY" => Some("JPY"),
        "홍콩" | "홍콩달러" | "홍콩 달러" | "홍콩HKD" => Some("HKD"),
        "중국" | "중국위안" | "중국 위안" | "중국CNY" => Some("CNY"),
        "베트남" | "베트남동" | "베트남 동" | "베트남VND" => Some("VND"),
        name if name.len() == 3 && name.bytes().all(|b| b.is_ascii_alphabetic()) => Some(name),
        _ => None,
    }
}

fn mcp_holding(provider: &str, row: &Value) -> Result<ParsedHolding> {
    let category = string(row, "category").context("보유종목 분류를 확인할 수 없습니다")?;
    let quantity = number(&row["quantityValue"]).filter(|n| *n >= 0.0);
    let price = number(&row["currentPriceValue"]).map(f64::abs);
    let currency = string(row, "currency")
        .and_then(currency_name)
        .or_else(|| {
            (category != "foreign_stock" && string(row, "currency").is_none()).then_some("KRW")
        })
        .context("보유종목의 거래 통화를 확인할 수 없습니다")?;
    let currency = ops::normalize_currency(currency)?;
    ensure!(
        category != "foreign_stock" || currency != "KRW",
        "해외 보유종목의 거래 통화를 확인할 수 없습니다"
    );
    let native_or_krw = |native: &str, krw: &str| {
        number(&row[native]).or_else(|| {
            if currency == "KRW" {
                number(&row[krw])
            } else if provider == "korsec" {
                // 한국투자 정규화 응답에는 외화 금액이 raw의 원본 필드에 있다.
                match native {
                    "nativePurchaseAmountValue" => number(&row["raw"]["frcr_pchs_amt"]),
                    "nativeEvaluationAmountValue" => number(&row["raw"]["frcr_evlu_amt2"]),
                    _ => None,
                }
            } else {
                None
            }
        })
    };
    let cost_basis = number(&row["purchasePriceValue"]).filter(|n| *n >= 0.0);
    let purchase_amount = quantity
        .zip(cost_basis)
        .map(|(q, p)| q * p)
        .or_else(|| native_or_krw("nativePurchaseAmountValue", "purchaseAmountValue"));
    let market_value = quantity
        .zip(price)
        .map(|(q, p)| q * p)
        .or_else(|| native_or_krw("nativeEvaluationAmountValue", "evaluationAmountValue"))
        .filter(|n| n.is_finite() && *n >= 0.0)
        .context("보유 평가액을 확인할 수 없습니다")?;
    let unrealized_gain = purchase_amount
        .map(|cost| market_value - cost)
        .or_else(|| native_or_krw("nativeProfitLossValue", "profitLossValue"));
    let code = string(row, "productCode").map(|code| {
        let code = symbol(code);
        if category != "foreign_stock" || !code.bytes().all(|b| b.is_ascii_digit()) {
            return code;
        }
        let suffix = match (currency.as_str(), string(row, "market").unwrap_or("")) {
            ("JPY", _) => ".T",
            ("HKD", _) => ".HK",
            ("CNY", "SHAA" | "SHS" | "상해" | "상하이") => ".SS",
            ("CNY", "SZAA" | "SZS" | "심천" | "선전") => ".SZ",
            _ => "",
        };
        code + suffix
    });
    let name = string(row, "productName")
        .or(code.as_deref())
        .context("보유종목을 식별할 수 없습니다")?;
    Ok(ParsedHolding {
        name: name.into(),
        symbol: code,
        currency,
        quantity,
        price,
        market_value,
        cost_basis,
        purchase_amount,
        unrealized_gain,
        return_rate: number(&row["returnRateValue"]),
        asset_class: match category {
            "cash" | "cma" => Some("cash".into()),
            _ => None,
        },
        sector_name: None,
        strategy_tags: Vec::new(),
    })
}

fn typed_account(raw: Option<&str>) -> AccountType {
    let Some(raw) = raw else {
        return AccountType::General;
    };
    AccountType::parse(raw).unwrap_or_else(|| {
        let text = raw.to_ascii_uppercase();
        if text.contains("ISA") {
            AccountType::Isa
        } else if text.contains("연금저축") {
            AccountType::PensionSavings
        } else if text.contains("CMA") {
            AccountType::Cma
        } else if text.contains("금현물") {
            AccountType::Gold
        } else {
            AccountType::General
        }
    })
}

fn company_names(provider: &str) -> &'static [&'static str] {
    match provider {
        "kb" => &["KB증권", "KB Securities"],
        "samsungpop" => &["삼성증권", "Samsung Securities POP"],
        "shinhansec" => &[
            "신한투자증권",
            "신한증권",
            "신한금융투자",
            "Shinhan Securities",
        ],
        "miraeasset" => &["미래에셋증권", "Mirae Asset Securities"],
        "nhsec" => &["NH투자증권", "나무증권", "NH Investment & Securities"],
        "korsec" => &["한국투자증권", "한투", "Korea Investment & Securities"],
        "kiwoom" => &["키움증권", "Kiwoom Securities OpenAPI"],
        _ => &[],
    }
}

fn matches_company(provider: &str, company: &str) -> bool {
    company_names(provider)
        .iter()
        .any(|name| company.trim().eq_ignore_ascii_case(name))
}

fn matches_account(provider: &str, account: &model::Account, key: &str, fields: &Fields) -> bool {
    matches_company(provider, &account.company)
        && account_key(&account.account_number).is_some_and(|registered| {
            registered == key
                || (provider == "korsec"
                    && fields.get("account_number") == Some(&registered)
                    && fields
                        .get("product_code")
                        .is_some_and(|code| format!("{registered}{code}") == key))
        })
}

struct AccountSnapshot {
    key: String,
    account_type: AccountType,
    holdings: Vec<ParsedHolding>,
}

async fn apply_account(
    store: &Store,
    provider: &str,
    fields: &Fields,
    snapshot: &AccountSnapshot,
) -> Result<Vec<i64>> {
    let txn = store.db.begin_write().await?;
    let accounts = model::load_accounts(&txn).await?;
    let mut matches = accounts
        .iter()
        .filter(|a| matches_account(provider, a, &snapshot.key, fields));
    let account = matches.next();
    ensure!(
        matches.next().is_none(),
        "계좌번호가 중복 등록되어 있습니다"
    );
    ensure!(
        provider != "kb" || account.is_some(),
        "KB Open API 키에 연결된 계좌를 먼저 원장에 등록하세요"
    );
    let has_foreign = snapshot.holdings.iter().any(|h| h.currency != "KRW");
    let has_domestic = snapshot.holdings.iter().any(|h| h.currency == "KRW");
    let data = if let Some(a) = account {
        ParsedAccountData {
            company: a.company.clone(),
            account_number: a.account_number.clone(),
            account_type: a.account_type,
            holdings: snapshot.holdings.clone(),
        }
    } else {
        ParsedAccountData {
            company: company_names(provider)[0].into(),
            account_number: snapshot.key.clone(),
            account_type: snapshot.account_type,
            holdings: snapshot.holdings.clone(),
        }
    };
    let date = kst(Utc::now()).format("%Y-%m-%d").to_string();
    let result = xlsx_import::apply_snapshot(
        &txn,
        BrokerFormat::Generic,
        vec![data],
        &ImportOptions {
            allow_new_account: provider != "kb",
            valuation_date: Some(&date),
            ..Default::default()
        },
        SnapshotTime::AtApply,
        |old, stock| match provider {
            // 이 API들은 예수금·별도 금융상품까지 포함하는 계좌 전체 스냅샷을 반환하지 않는다.
            "kb" | "korsec" | "kiwoom" => stock.is_some_and(|s| {
                s.asset_class != "cash"
                    && s.symbol
                        .as_deref()
                        .is_some_and(super::market::is_quote_symbol)
                    && match provider {
                        "kiwoom" => old.currency == "KRW",
                        // upstream은 한국투자 해외 잔고 조회 실패를 빈 목록으로 보고한다.
                        "korsec" if old.currency == "KRW" => has_domestic,
                        "korsec" => has_foreign,
                        _ => true,
                    }
            }),
            _ => true,
        },
    )
    .await;
    let result = match result {
        Ok(result) => result,
        Err(e) => {
            txn.rollback().await?;
            return Err(e);
        }
    };
    txn.commit().await?;
    Ok(result.priced_holding_ids)
}

async fn kb_pages(
    store: &Store,
    kind: &str,
    record: &str,
    count: &str,
    account: &str,
) -> Result<Vec<Value>> {
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut holdings = Vec::new();
    for _ in 0..100 {
        let body = store
            .kb
            .query(
                &store.db,
                Inquiry {
                    kind: kind.into(),
                    next_key: cursor,
                    symbol: None,
                    exchange: None,
                },
            )
            .await?;
        let body = &body["data"];
        if let Some(reported) = string(body, "acnt_no") {
            ensure!(
                account_key(reported).as_deref() == Some(account),
                "KB API 응답 계좌가 연결된 계좌와 일치하지 않습니다"
            );
        }
        let rows = body[record].as_array();
        let record_count = number(&body[count]);
        ensure!(
            rows.is_some() || record_count == Some(0.0),
            "KB 보유종목 목록이 없습니다"
        );
        if let Some(rows) = rows {
            ensure!(
                record_count.is_none_or(|count| count == rows.len() as f64),
                "KB 보유종목 목록이 일부만 반환되었습니다"
            );
            holdings.extend(rows.iter().cloned());
        }
        cursor = string(body, "nxt_key").map(str::to_owned);
        let Some(next) = &cursor else {
            return Ok(holdings);
        };
        ensure!(
            seen.insert(next.clone()),
            "KB 보유종목 페이지가 반복되었습니다"
        );
    }
    bail!("KB 보유종목의 마지막 페이지를 확인할 수 없습니다")
}

fn kb_account(fields: &Fields) -> Result<String> {
    fields
        .get("account_number")
        .and_then(|v| account_key(v))
        .context("보유종목을 조회할 KB 계좌번호를 등록하세요")
}

async fn kb_balances(store: &Store, account: &str) -> Result<(Vec<Value>, Vec<Value>)> {
    let domestic = kb_pages(store, "domestic_balance", "Record1", "grid_cnt1", account).await?;
    let overseas = kb_pages(store, "overseas_balance", "Record2", "grid_cnt2", account).await?;
    Ok((domestic, overseas))
}

async fn kb_holdings(
    store: &Store,
    fields: &Fields,
    prices: Option<&Prices>,
) -> Result<AccountSnapshot> {
    let account = kb_account(fields)?;
    let binding = store
        .kb
        .connection_binding(&store.db)
        .await?
        .context("KB증권 Open API를 먼저 연결하세요")?;
    ensure!(
        fields.get("_binding") == Some(&binding),
        "KB 키에 연결된 계좌번호를 다시 저장하세요"
    );
    let (domestic, overseas) = kb_balances(store, &account).await?;
    let mut holdings = Vec::new();
    for (rows, foreign) in [(&domestic, false), (&overseas, true)] {
        for row in rows {
            let q = number(&row[if foreign { "frgn_hld_q_p6" } else { "gnrl_q" }])
                .filter(|n| *n >= 0.0)
                .context("KB 보유 수량이 올바르지 않습니다")?;
            if q == 0.0 {
                continue;
            }
            let code = symbol(
                string(row, if foreign { "is_cd" } else { "is_no" })
                    .context("KB 종목코드가 없습니다")?,
            );
            let name = string(row, "is_nm").unwrap_or(&code).to_owned();
            let (currency, price, cost_basis) = if foreign {
                let currency = string(row, "crncy_clsf_nm")
                    .and_then(currency_name)
                    .context("KB 해외주식의 거래 통화가 없습니다")?;
                let price = number(&row["now_prc_p4"])
                    .filter(|p| *p > 0.0)
                    .context("KB 해외주식의 현재가가 없습니다")?;
                (
                    currency,
                    price,
                    number(&row["byng_avr_prc_p4"]).filter(|p| *p > 0.0),
                )
            } else {
                let price = match prices.and_then(|prices| holding_price(prices, &code, "KRW")) {
                    Some(price) => price,
                    None => kb_domestic_price(store, &code).await?,
                };
                ("KRW", price, None)
            };
            holdings.push(ParsedHolding {
                name,
                symbol: Some(code),
                currency: currency.into(),
                quantity: Some(q),
                price: Some(price),
                market_value: q * price,
                cost_basis,
                purchase_amount: cost_basis.map(|p| q * p),
                unrealized_gain: cost_basis.map(|p| q * (price - p)),
                return_rate: None,
                asset_class: None,
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        }
    }
    Ok(AccountSnapshot {
        key: account,
        account_type: AccountType::General,
        holdings,
    })
}

fn account_error(error: &anyhow::Error) -> anyhow::Error {
    if let Some(fx) = error.downcast_ref::<xlsx_import::MissingFxRates>() {
        return anyhow::anyhow!("{fx}");
    }
    let message = error.to_string();
    if message == "계좌번호가 중복 등록되어 있습니다"
        || message == "KB Open API 키에 연결된 계좌를 먼저 원장에 등록하세요"
    {
        return anyhow::anyhow!("{message}");
    }
    anyhow::anyhow!("계좌 스냅샷을 원장에 반영할 수 없습니다")
}

fn credential_version(fields: &Fields, sealed: &[u8]) -> Option<String> {
    (fields.contains_key("app_key") || fields.contains_key("user_id")).then(|| {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        use ring::digest::{SHA256, digest};

        URL_SAFE_NO_PAD.encode(digest(&SHA256, sealed))
    })
}

fn broker_environment(provider: &str, fields: &Fields) -> Fields {
    let prefix = provider.to_ascii_uppercase();
    let mode = match provider {
        "korsec" | "kiwoom" => "api",
        _ if fields.contains_key("user_id") => "credentials",
        _ => "manual_session",
    };
    let mut environment = Fields::from([(format!("{prefix}_AUTH_MODE"), mode.into())]);
    for (key, suffix) in [
        ("app_key", "APP_KEY"),
        ("app_secret", "SECRET_KEY"),
        ("user_id", "USER_ID"),
        ("user_password", "USER_PASSWORD"),
        ("account_password", "ACCOUNT_PASSWORD"),
        (
            "account_number",
            if provider == "samsungpop" {
                "ACCOUNT_NUMBER_HINT"
            } else {
                "ACCOUNT_NUMBER"
            },
        ),
        ("product_code", "ACCOUNT_PRODUCT_CODE"),
    ] {
        if let Some(value) = fields.get(key) {
            environment.insert(format!("{prefix}_{suffix}"), value.clone());
        }
    }
    environment
}

fn broker_command(
    store: &Store,
    provider: &str,
    version: Option<&str>,
    environment: &Fields,
) -> Result<Command> {
    let script = std::env::var_os("STOCK_BROKER_MCP_ENTRY")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .context("서버에 Oh-My-Stock-MCP 실행 파일을 설정하세요")?;
    std::fs::create_dir_all(&store.broker_dir)?;
    let directory = store.broker_dir.canonicalize()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let directory = match version {
        Some(version) => {
            let path = directory.join(format!("{provider}-{version}"));
            std::fs::create_dir_all(&path)?;
            path
        }
        None => directory,
    };
    let mut command = Command::new("node");
    command.arg(script).current_dir(&directory).env_clear();
    for name in [
        "PATH",
        "HOME",
        "PLAYWRIGHT_BROWSERS_PATH",
        "NODE_EXTRA_CA_CERTS",
        "BROWSER_EXECUTABLE_PATH",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .envs(environment)
        .env("STOCK_MCP_DATA_DIR", directory)
        .env("BROWSER_HEADLESS", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

async fn mcp_holdings(
    store: &Store,
    provider: &str,
    version: Option<&str>,
    environment: &Fields,
) -> Result<Value> {
    let mut child = broker_command(store, provider, version, environment)?
        .spawn()
        .context("Oh-My-Stock-MCP를 실행할 수 없습니다")?;
    let mut stdin = child
        .stdin
        .take()
        .context("MCP 요청 스트림을 열 수 없습니다")?;
    let mut stdout = BufReader::new(
        child
            .stdout
            .take()
            .context("MCP 응답 스트림을 열 수 없습니다")?,
    );
    let result = async {
        send(&mut stdin, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"stock-portfolio","version":env!("CARGO_PKG_VERSION")}
        }})).await?;
        receive(&mut stdout, 1).await?;
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await?;
        send(&mut stdin, json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"get_normalized_holdings","arguments":{"brokerId":provider,"allAccounts":true,"headless":true,"forceRefresh":true}
        }})).await?;
        let result = receive(&mut stdout, 2).await?;
        ensure!(
            result["isError"] != true,
            "보유종목 조회에 실패했습니다. 증권사 인증과 조회 권한을 확인하세요"
        );
        let data = result
            .get("structuredContent")
            .cloned()
            .context("MCP 보유종목 응답이 없습니다")?;
        ensure!(
            data["brokerId"] == provider,
            "MCP 응답의 증권사가 일치하지 않습니다"
        );
        Ok(data)
    };
    let result = tokio::time::timeout(Duration::from_secs(180), result).await;
    drop(stdin);
    // 표준 입력을 닫으면 MCP 서버가 브라우저를 정리할 수 있다.
    if tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    result.context("증권사 보유종목 조회 시간이 초과되었습니다")?
}

async fn send(stdin: &mut tokio::process::ChildStdin, value: Value) -> Result<()> {
    stdin
        .write_all(format!("{value}\n").as_bytes())
        .await
        .context("MCP 요청을 보낼 수 없습니다")
}

async fn receive(stdout: &mut BufReader<tokio::process::ChildStdout>, id: u64) -> Result<Value> {
    for _ in 0..100 {
        let mut data = Vec::new();
        stdout
            .take(16 * 1024 * 1024)
            .read_until(b'\n', &mut data)
            .await
            .context("MCP 응답을 읽을 수 없습니다")?;
        ensure!(
            data.last() == Some(&b'\n'),
            "MCP 응답이 없거나 제한을 초과했습니다"
        );
        if let Ok(message) = serde_json::from_slice::<Value>(&data)
            && message["id"].as_u64() == Some(id)
        {
            return message
                .get("result")
                .cloned()
                .context("MCP 조회 요청에 실패했습니다");
        }
    }
    bail!("MCP 조회 응답을 찾을 수 없습니다")
}

async fn fetch_holdings(
    store: &Store,
    provider: &str,
    fields: &Fields,
    sealed: &[u8],
) -> Result<Value> {
    if crate::envelope::enabled() {
        let data = worker::api(store.db.id, provider, fields, "holdings", Value::Null).await?;
        ensure!(data["brokerId"] == provider, "증권사가 일치하지 않습니다");
        return Ok(data);
    }
    let version = credential_version(fields, sealed);
    let environment = broker_environment(provider, fields);
    mcp_holdings(store, provider, version.as_deref(), &environment).await
}

pub(super) async fn verify_connection(
    store: &Store,
    provider: &str,
    fields: &Fields,
    sealed: &[u8],
) -> Result<()> {
    if provider == "kb" {
        kb_balances(store, &kb_account(fields)?).await?;
    } else {
        let data = fetch_holdings(store, provider, fields, sealed).await?;
        let rows = mcp_rows(&data)?;
        ensure!(
            rows.iter().all(|row| row["brokerId"] == provider),
            "MCP 응답의 증권사가 일치하지 않습니다"
        );
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct SyncResult {
    pub(super) accounts: usize,
    pub(super) errors: Vec<String>,
    pub(super) priced_holding_ids: Vec<i64>,
    pending: Option<(Fields, Vec<AccountSnapshot>)>,
}

impl SyncResult {
    pub(super) fn pending_currencies(&self) -> impl Iterator<Item = &str> {
        self.pending
            .iter()
            .flat_map(|(_, accounts)| accounts)
            .flat_map(|account| &account.holdings)
            .map(|holding| holding.currency.as_str())
            .filter(|currency| *currency != "KRW")
    }

    pub(super) async fn apply_pending(&mut self, store: &Store, provider: &str) {
        if let Some((fields, accounts)) = self.pending.take() {
            for account in accounts {
                match apply_account(store, provider, &fields, &account).await {
                    Ok(priced_ids) => {
                        self.accounts += 1;
                        self.priced_holding_ids.extend(priced_ids);
                    }
                    Err(e) => self.errors.push(account_error(&e).to_string()),
                }
            }
        }
    }
}

pub(super) async fn sync(
    store: &Store,
    provider: &str,
    prices: Option<&mut Prices>,
    defer_missing_fx: bool,
) -> Result<SyncResult> {
    let sealed = sealed_credentials(store, provider)
        .await?
        .context("증권사 연동을 먼저 저장하세요")?;
    let fields = store.kb.unpack(store.db.id, provider, &sealed)?;
    let accounts = if provider == "kb" {
        vec![Ok(kb_holdings(store, &fields, prices.as_deref()).await?)]
    } else {
        let data = fetch_holdings(store, provider, &fields, &sealed).await?;
        mcp_accounts(provider, &fields, &data)?
    };
    Ok(apply_accounts(store, provider, fields, accounts, prices, defer_missing_fx).await)
}

fn mcp_rows(data: &Value) -> Result<&[Value]> {
    let rows = data["holdings"]
        .as_array()
        .context("MCP 보유종목 목록이 없습니다")?;
    ensure!(
        data["count"].as_u64() == Some(rows.len() as u64),
        "MCP 보유종목 목록이 일부만 반환되었습니다"
    );
    Ok(rows)
}

fn mcp_accounts(
    provider: &str,
    fields: &Fields,
    data: &Value,
) -> Result<Vec<Result<AccountSnapshot>>> {
    let mut groups = BTreeMap::<String, Vec<&Value>>::new();
    let mut unidentified = 0;
    for row in mcp_rows(data)? {
        let Some(mut account) = string(row, "accountNumber").and_then(account_key) else {
            unidentified += 1;
            continue;
        };
        if row["brokerId"] != provider {
            unidentified += 1;
            continue;
        }
        if provider == "korsec" {
            let base = fields
                .get("account_number")
                .context("한국투자증권 계좌번호가 없습니다")?;
            let product = fields
                .get("product_code")
                .context("한국투자증권 상품코드가 없습니다")?;
            let full = format!("{base}{product}");
            if account != *base && account != full {
                unidentified += 1;
                continue;
            }
            account = full;
        }
        groups.entry(account).or_default().push(row);
    }
    // 식별할 수 없는 행이 섞이면 어느 계좌가 일부만 반환됐는지 알 수 없다.
    ensure!(
        unidentified == 0,
        "계좌를 식별할 수 없는 보유종목이 있어 반영을 보류했습니다"
    );
    ensure!(
        !groups.is_empty(),
        "응답에서 보유종목을 확인할 수 있는 계좌가 없습니다"
    );
    Ok(groups
        .into_iter()
        .map(|(key, rows)| {
            Ok(AccountSnapshot {
                key,
                account_type: typed_account(string(rows[0], "accountType")),
                holdings: rows
                    .into_iter()
                    .map(|row| mcp_holding(provider, row))
                    .collect::<Result<_>>()?,
            })
        })
        .collect())
}

async fn apply_accounts(
    store: &Store,
    provider: &str,
    fields: Fields,
    accounts: Vec<Result<AccountSnapshot>>,
    mut prices: Option<&mut Prices>,
    defer_missing_fx: bool,
) -> SyncResult {
    let mut result = SyncResult::default();
    let mut pending = Vec::new();
    for account in accounts {
        let account = match account {
            Ok(account) => account,
            Err(e) => {
                result.errors.push(e.to_string());
                continue;
            }
        };
        let deferred = match apply_account(store, provider, &fields, &account).await {
            Ok(priced_ids) => {
                result.accounts += 1;
                result.priced_holding_ids.extend(priced_ids);
                false
            }
            Err(e) if defer_missing_fx && e.is::<xlsx_import::MissingFxRates>() => true,
            Err(e) => {
                result.errors.push(account_error(&e).to_string());
                continue;
            }
        };
        if let Some(prices) = prices.as_deref_mut() {
            remember_holding_prices(prices, provider, &account.holdings);
        }
        if deferred {
            pending.push(account);
        }
    }
    if !pending.is_empty() {
        result.pending = Some((fields, pending));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{auth::sql, db, family::Store};
    use sea_orm::ConnectionTrait;

    async fn apply_mcp_holdings(
        store: &Store,
        fields: &Fields,
        data: &Value,
    ) -> Result<SyncResult> {
        let accounts = mcp_accounts("samsungpop", fields, data)?;
        Ok(apply_accounts(store, "samsungpop", fields.clone(), accounts, None, false).await)
    }

    #[tokio::test]
    async fn account_waits_for_missing_fx_without_refetching() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("integration.db");
        let store = Store::new(db::connect(&path).await.unwrap(), &path);
        let data = json!({"count":1,"holdings":[{
            "brokerId": "samsungpop", "accountNumber": "111111", "category": "foreign_stock",
            "productCode": "NVDA", "quantityValue": 2, "currentPriceValue": 100,
            "currency": "USD"
        }]});
        let fields = Fields::new();
        let accounts = mcp_accounts("samsungpop", &fields, &data).unwrap();
        let mut prices = Prices::new();
        let mut result = apply_accounts(
            &store,
            "samsungpop",
            fields,
            accounts,
            Some(&mut prices),
            true,
        )
        .await;
        assert_eq!(result.accounts, 0);
        assert!(result.errors.is_empty());
        assert!(result.priced_holding_ids.is_empty());
        assert_eq!(result.pending_currencies().collect::<Vec<_>>(), ["USD"]);
        assert!(model::load_holdings(&store.db).await.unwrap().is_empty());
        assert_eq!(holding_price(&prices, "NVDA", "USD"), Some(100.0));

        super::super::market::save_fx(&store, BTreeMap::from([("USD".into(), 1400.0)]))
            .await
            .unwrap();
        result.apply_pending(&store, "samsungpop").await;
        assert_eq!(result.accounts, 1);
        assert!(result.errors.is_empty());
        let holdings = model::load_holdings(&store.db).await.unwrap();
        assert_eq!(result.priced_holding_ids, [holdings[0].id]);
        assert_eq!(holdings[0].price, Some(100.0));
        assert_eq!(holdings[0].market_value, 200.0);
    }

    #[tokio::test]
    async fn snapshot_replaces_only_reported_accounts() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("integration.db");
        let db = db::connect(&path).await.unwrap();
        let store = Store::new(db, &path);
        let fields = Fields::new();
        let row = |account: &str, code: &str| {
            json!({
                "brokerId": "samsungpop", "accountNumber": account, "category": "domestic_stock",
                "productCode": code, "productName": code, "quantityValue": 2, "currentPriceValue": 100,
            })
        };
        let first = json!({"count":3,"holdings":[row("111-111", "005930"), row("111111", "000660"), row("222222", "035720")]});
        assert_eq!(
            apply_mcp_holdings(&store, &fields, &first)
                .await
                .unwrap()
                .accounts,
            2
        );
        let accounts = model::load_accounts(&store.db).await.unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(
            accounts
                .iter()
                .all(|account| account.last_synced_at.is_some())
        );
        let previous_sync = "2026-01-01T00:00:00.000Z";
        store
            .db
            .conn
            .execute_raw(sql(
                &store.db.conn,
                "UPDATE portfolio_accounts SET last_synced_at=? WHERE portfolio_id=?",
                [previous_sync.into(), store.db.id.into()],
            ))
            .await
            .unwrap();
        let second = json!({"count":1,"holdings":[row("111-111", "005930")]});
        assert_eq!(
            apply_mcp_holdings(&store, &fields, &second)
                .await
                .unwrap()
                .accounts,
            1
        );
        let rows = store.db.conn.query_all_raw(sql(&store.db.conn, "SELECT a.account_number,s.symbol,h.market_value
            FROM portfolio_holdings h JOIN portfolio_accounts a ON a.id=h.account_id AND a.portfolio_id=h.portfolio_id
            JOIN portfolio_stocks s ON s.id=h.stock_id AND s.portfolio_id=h.portfolio_id
            WHERE h.portfolio_id=? ORDER BY a.account_number", [store.db.id.into()])).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].try_get_by_index::<String>(0).unwrap(), "111111");
        assert_eq!(rows[0].try_get_by_index::<String>(1).unwrap(), "005930");
        assert_eq!(rows[1].try_get_by_index::<String>(0).unwrap(), "222222");
        assert_eq!(rows[1].try_get_by_index::<String>(1).unwrap(), "035720");
        assert_eq!(rows[1].try_get_by_index::<f64>(2).unwrap(), 200.0);
        assert_eq!(model::load_stocks(&store.db).await.unwrap().len(), 3);
        let synced_accounts = model::load_accounts(&store.db).await.unwrap();
        for account in &synced_accounts {
            let synced_at = account.last_synced_at.as_deref().unwrap();
            assert_eq!(
                synced_at == previous_sync,
                account.account_number == "222222"
            );
        }

        let masked = json!({"count":1,"holdings":[row("111-***", "000660")]});
        assert!(apply_mcp_holdings(&store, &fields, &masked).await.is_err());
        let malformed = json!({"count":1,"holdings":[{"brokerId":"samsungpop","accountNumber":"111111","category":"domestic_stock"}]});
        let result = apply_mcp_holdings(&store, &fields, &malformed)
            .await
            .unwrap();
        assert_eq!(result.accounts, 0);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(model::load_holdings(&store.db).await.unwrap().len(), 2);
        for account in synced_accounts {
            let current = model::load_account(&store.db, account.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(current.last_synced_at, account.last_synced_at);
        }
    }
}
