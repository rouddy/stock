//! 원장별 연결 설정과 자동·수동 동기화.
mod brokers;
mod gateway;
mod kis;
mod kiwoom;
mod ls;
mod market;
mod scheduled;
mod tokens;
mod toss;
pub(crate) mod worker;
pub use gateway::serve;
pub(crate) use kis::Api as KisApi;
pub(crate) use kiwoom::Api as KiwoomApi;
pub(crate) use gateway::{ApiErrorKind, ApiLookupResult};

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, FixedOffset, NaiveTime, TimeZone, Utc};
use sea_orm::{ConnectionTrait, DbBackend};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    auth::sql,
    family::{Portfolios, Store},
    kb::Kb,
};

const FX_SOURCES: &[&str] = &["koreaexim", "hana", "kb", toss::PROVIDER];
const QUOTE_SOURCES: &[&str] = &["kb", kis::PROVIDER, kiwoom::PROVIDER, toss::PROVIDER, ls::PROVIDER];
#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    interval_hours: u32,
    fx_provider: Option<String>,
    quote_provider: Option<String>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            interval_hours: 24,
            fx_provider: None,
            quote_provider: None,
        }
    }
}

struct SavedSchedule {
    schedule: Schedule,
    active_since: i64,
    last_slot: i64,
    last_run: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionInput {
    sync_holdings: bool,
    // 생략한 값은 저장된 값을 유지한다. 빈 문자열을 보내면 해당 필드를 제거한다.
    fields: Option<BTreeMap<String, String>>,
}

pub type Fields = BTreeMap<String, String>;

fn allowed_fields(provider: &str) -> Option<&'static [&'static str]> {
    Some(match provider {
        "koreaexim" | "hana" => &["api_key"],
        "kb" => &["account_number"],
        kis::PROVIDER => &["app_key", "app_secret", "account_number", "product_code"],
        kiwoom::PROVIDER | ls::PROVIDER => &["app_key", "app_secret", "account_number"],
        toss::PROVIDER => &["client_id", "client_secret", "account_number"],
        _ => return None,
    })
}

async fn load_schedule(store: &Store) -> Result<SavedSchedule> {
    let row = store.db.conn.query_one_raw(sql(&store.db.conn,
        "SELECT interval_hours,fx_provider,quote_provider,active_since,last_slot,last_run FROM integration_schedule WHERE portfolio_id=?", [store.db.id.into()]
    )).await?;
    let Some(row) = row else {
        return Ok(SavedSchedule {
            schedule: Schedule::default(),
            active_since: 0,
            last_slot: 0,
            last_run: None,
        });
    };
    Ok(SavedSchedule {
        schedule: Schedule {
            interval_hours: row.try_get_by_index::<i32>(0)?.try_into()?,
            fx_provider: row.try_get_by_index::<Option<String>>(1)?.filter(|provider| FX_SOURCES.contains(&provider.as_str())),
            quote_provider: row.try_get_by_index::<Option<String>>(2)?.filter(|provider| QUOTE_SOURCES.contains(&provider.as_str())),
        },
        active_since: row.try_get_by_index(3)?,
        last_slot: row.try_get_by_index(4)?,
        last_run: row
            .try_get_by_index::<Option<String>>(5)?
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
    })
}

pub async fn status(store: &Store) -> Result<Value> {
    let stored = load_schedule(store).await?;
    let rows = store
        .db
        .conn
        .query_all_raw(sql(
            &store.db.conn,
            "SELECT provider,sync_holdings,sealed FROM integration_connections WHERE portfolio_id=?",
            [store.db.id.into()],
        ))
        .await?;
    let mut connections = BTreeMap::new();
    for row in rows {
        let provider: String = row.try_get_by_index(0)?;
        let Some(allowed) = allowed_fields(&provider) else { continue };
        let sealed: Vec<u8> = row.try_get_by_index(2)?;
        // 복호화할 수 없는 연결도 화면에서 해제할 수 있어야 한다.
        let fields: Fields = store
            .kb
            .unpack(store.db.id, &provider, &sealed)
            .unwrap_or_default();
        let saved_secrets: Vec<_> = allowed.iter().filter(|key| fields.contains_key(**key)).collect();
        connections.insert(
            provider,
            json!({
                "configured": true,
                "sync_holdings": row.try_get_by_index::<bool>(1)?,
                "public_fields": {},
                "saved_secrets": saved_secrets,
            }),
        );
    }
    Ok(json!({
        "schedule": stored.schedule,
        "connections": connections,
        "kb": Kb::status(&store.db).await?,
        "last_run": stored.last_run,
        "running": store.sync.try_lock().is_err(),
    }))
}

pub async fn save_schedule(store: &Store, input: Schedule) -> Result<()> {
    ensure!(
        [12, 24, 168].contains(&input.interval_hours),
        "조회 주기를 확인하세요"
    );
    ensure!(
        input
            .fx_provider
            .as_deref()
            .is_none_or(|p| FX_SOURCES.contains(&p)),
        "환율 조회 API를 확인하세요"
    );
    ensure!(
        input
            .quote_provider
            .as_deref()
            .is_none_or(|p| QUOTE_SOURCES.contains(&p)),
        "현재가 조회 API를 확인하세요"
    );
    let _lock = store.sync.try_lock().context("동기화가 진행 중입니다")?;
    let query = if store.db.conn.get_database_backend() == DbBackend::MySql {
        "INSERT INTO integration_schedule (portfolio_id,interval_hours,fx_provider,quote_provider,active_since)
         VALUES (?,?,?,?,?) ON DUPLICATE KEY UPDATE interval_hours=VALUES(interval_hours),
         fx_provider=VALUES(fx_provider),quote_provider=VALUES(quote_provider),active_since=VALUES(active_since)"
    } else {
        "INSERT INTO integration_schedule (portfolio_id,interval_hours,fx_provider,quote_provider,active_since)
         VALUES (?,?,?,?,?) ON CONFLICT(portfolio_id) DO UPDATE SET interval_hours=excluded.interval_hours,
         fx_provider=excluded.fx_provider,quote_provider=excluded.quote_provider,active_since=excluded.active_since"
    };
    store
        .db
        .conn
        .execute_raw(sql(
            &store.db.conn,
            query,
            [
                store.db.id.into(),
                (input.interval_hours as i32).into(),
                input.fx_provider.into(),
                input.quote_provider.into(),
                Utc::now().timestamp().into(),
            ],
        ))
        .await?;
    Ok(())
}

async fn sealed_credentials(store: &Store, provider: &str) -> Result<Option<Vec<u8>>> {
    let row = store
        .db
        .conn
        .query_one_raw(sql(
            &store.db.conn,
            "SELECT sealed FROM integration_connections WHERE portfolio_id=? AND provider=?",
            [store.db.id.into(), provider.into()],
        ))
        .await?;
    Ok(row.map(|row| row.try_get_by_index(0)).transpose()?)
}

async fn credentials(store: &Store, provider: &str) -> Result<Fields> {
    match sealed_credentials(store, provider).await? {
        Some(sealed) => store.kb.unpack(store.db.id, provider, &sealed),
        None => Ok(Fields::new()),
    }
}

pub async fn save_connection(store: &Store, provider: &str, input: ConnectionInput) -> Result<()> {
    let allowed = allowed_fields(provider).context("지원하지 않는 연동입니다")?;
    ensure!(
        !input.sync_holdings || QUOTE_SOURCES.contains(&provider),
        "보유종목 조회는 증권사 연결에서 지원합니다"
    );
    let _lock = store.sync.try_lock().context("동기화가 진행 중입니다")?;
    let stored = sealed_credentials(store, provider).await?;
    let previous = match &stored {
        Some(sealed) => store.kb.unpack(store.db.id, provider, sealed)?,
        None => Fields::new(),
    };
    let mut fields = previous.clone();
    for (key, value) in input.fields.unwrap_or_default() {
        ensure!(
            allowed.contains(&key.as_str()),
            "지원하지 않는 설정 항목입니다"
        );
        let value = value.trim();
        ensure!(
            value.len() <= 512 && !value.chars().any(char::is_control),
            "연동 입력값을 확인하세요"
        );
        if value.is_empty() {
            fields.remove(&key);
        } else {
            fields.insert(
                key.clone(),
                crate::envelope::protect(store.db.id, provider, &key, value.to_owned())?,
            );
        }
    }
    let kb_account_changed =
        provider == "kb" && fields.contains_key("account_number") && fields != previous;
    match provider {
        "koreaexim" | "hana" => ensure!(fields.contains_key("api_key"), "API Key를 입력하세요"),
        "kb" if input.sync_holdings || kb_account_changed => {
            let binding = store
                .kb
                .connection_binding(&store.db)
                .await?
                .context("KB증권 Open API를 먼저 연결하세요")?;
            ensure!(
                fields
                    .get("account_number")
                    .and_then(|v| brokers::account_key(v))
                    .is_some(),
                "KB Open API 키가 연결된 계좌번호를 입력하세요"
            );
            fields.insert("_binding".into(), binding);
        }
        _ => {}
    }
    let changed = stored.is_none() || fields != previous;
    let sealed = match stored {
        Some(sealed) if !changed => sealed,
        _ => store.kb.pack(store.db.id, provider, &fields)?,
    };
    if provider == "kb" && (input.sync_holdings || kb_account_changed) {
        brokers::verify_connection(store, &fields).await?;
    }
    if provider == kis::PROVIDER {
        ensure!(fields.contains_key("app_key") && fields.contains_key("app_secret"),
            "한국투자증권 App Key와 App Secret을 등록하세요");
        let account = (input.sync_holdings || fields.contains_key("account_number") || fields.contains_key("product_code"))
            .then(|| kis::Account::from_fields(&fields)).transpose()?;
        if changed || input.sync_holdings {
            kis::query(store, &fields, kis::Inquiry::Verify { account }).await?;
        }
    }
    if provider == kiwoom::PROVIDER {
        let account = fields
            .get("account_number")
            .map(|number| kiwoom::account_number(number))
            .transpose()?;
        ensure!(
            !input.sync_holdings || account.is_some(),
            "키움증권 계좌번호 10자리를 입력하세요"
        );
        if changed || input.sync_holdings {
            kiwoom::query(store, &fields, kiwoom::Inquiry::Verify { account }).await?;
        }
    }
    if provider == toss::PROVIDER {
        let account = fields
            .get("account_number")
            .map(|number| toss::account_number(number))
            .transpose()?;
        ensure!(
            !input.sync_holdings || account.is_some(),
            "토스증권 계좌번호를 입력하세요"
        );
        if changed || input.sync_holdings {
            toss::query(store, &fields, toss::Inquiry::Verify { account }).await?;
        }
    }
    if provider == ls::PROVIDER {
        let account = fields
            .get("account_number")
            .map(|number| ls::account_number(number))
            .transpose()?;
        ensure!(!input.sync_holdings || account.is_some(), "LS증권 계좌번호를 입력하세요");
        if changed || input.sync_holdings {
            ls::query(store, &fields, ls::Inquiry::Verify { account }).await?;
        }
    }

    let query = if store.db.conn.get_database_backend() == DbBackend::MySql {
        "INSERT INTO integration_connections (portfolio_id,provider,sealed,sync_holdings) VALUES (?,?,?,?)
         ON DUPLICATE KEY UPDATE sealed=VALUES(sealed),sync_holdings=VALUES(sync_holdings)"
    } else {
        "INSERT INTO integration_connections (portfolio_id,provider,sealed,sync_holdings) VALUES (?,?,?,?)
         ON CONFLICT(portfolio_id,provider) DO UPDATE SET sealed=excluded.sealed,sync_holdings=excluded.sync_holdings"
    };
    let txn = store.db.begin().await?;
    txn.conn
        .execute_raw(sql(
            &store.db.conn,
            query,
            [
                store.db.id.into(),
                provider.into(),
                sealed.into(),
                input.sync_holdings.into(),
            ],
        ))
        .await?;
    if input.sync_holdings {
        let query = if store.db.conn.get_database_backend() == DbBackend::MySql {
            "INSERT IGNORE INTO integration_schedule (portfolio_id,interval_hours,active_since) VALUES (?,24,?)"
        } else {
            "INSERT INTO integration_schedule (portfolio_id,interval_hours,active_since) VALUES (?,24,?)
             ON CONFLICT(portfolio_id) DO NOTHING"
        };
        txn.conn
            .execute_raw(sql(
                &store.db.conn,
                query,
                [store.db.id.into(), Utc::now().timestamp().into()],
            ))
            .await?;
    }
    txn.commit().await?;
    Ok(())
}

pub async fn remove_connection(store: &Store, provider: &str) -> Result<()> {
    allowed_fields(provider).context("지원하지 않는 연동입니다")?;
    let _lock = store.sync.try_lock().context("동기화가 진행 중입니다")?;
    store
        .db
        .conn
        .execute_raw(sql(
            &store.db.conn,
            "DELETE FROM integration_connections WHERE portfolio_id=? AND provider=?",
            [store.db.id.into(), provider.into()],
        ))
        .await?;
    Ok(())
}

pub fn kst(now: DateTime<Utc>) -> DateTime<FixedOffset> {
    now.with_timezone(&FixedOffset::east_opt(9 * 3600).unwrap())
}

fn current_slot(now: DateTime<Utc>, interval: u32) -> i64 {
    let local = kst(now);
    let day = local.date_naive();
    let start = match interval {
        12 if local.time() >= NaiveTime::from_hms_opt(12, 0, 0).unwrap() => {
            day.and_hms_opt(12, 0, 0)
        }
        168 => (day - chrono::Days::new(day.weekday().num_days_from_monday().into()))
            .and_hms_opt(0, 0, 0),
        _ => day.and_hms_opt(0, 0, 0),
    };
    local
        .offset()
        .from_local_datetime(&start.unwrap())
        .single()
        .unwrap()
        .timestamp()
}

#[derive(Default, Serialize)]
struct Report {
    fx_rates: usize,
    prices: usize,
    accounts: usize,
    errors: Vec<String>,
}

impl Report {
    fn completed(self) -> String {
        json!({"completed_at": Utc::now().to_rfc3339(), "report": self}).to_string()
    }
}

async fn perform(store: &Store, schedule: Schedule, brokers_enabled: Vec<String>, report: &mut Report) {
    if let Some(provider) = schedule.fx_provider {
        let result = match market::fetch_fx(store, &provider).await {
            Ok(rates) => market::save_fx(store, rates).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(count) => report.fx_rates = count,
            Err(e) => report.errors.push(format!("환율 ({provider}) · {e}")),
        }
    }
    for provider in brokers_enabled {
        match brokers::sync(store, &provider, None, false).await {
            Ok(result) => record_holdings(report, &provider, result),
            Err(e) => report.errors.push(format!("보유종목 ({provider}) · {e}")),
        }
    }
    if let Some(provider) = schedule.quote_provider {
        match market::sync_quotes(store, &provider).await {
            Ok((count, failed)) => {
                report.prices = count;
                if failed > 0 {
                    report.errors.push(format!(
                        "현재가 ({provider}) · {failed}개 종목의 시세를 확인할 수 없습니다"
                    ));
                }
            }
            Err(e) => report.errors.push(format!("현재가 ({provider}) · {e}")),
        }
    }
}

fn record_holdings(report: &mut Report, provider: &str, result: brokers::SyncResult) {
    report.accounts += result.accounts;
    report.errors.extend(
        result
            .errors
            .into_iter()
            .map(|e| format!("보유종목 ({provider}) · {e}")),
    );
}

async fn enabled_brokers(store: &Store) -> Result<Vec<String>> {
    let rows = store.db.conn.query_all_raw(store.db.statement(
        "SELECT provider FROM integration_connections WHERE portfolio_id=? AND sync_holdings=TRUE
         AND provider IN ('kb','kis','kiwoom_rest','toss','ls') ORDER BY provider"
    )).await?;
    Ok(rows.into_iter().map(|row| row.try_get_by_index(0)).collect::<Result<Vec<_>, _>>()?)
}

fn has_work(schedule: &Schedule, enabled: &[String]) -> bool {
    schedule.fx_provider.is_some() || schedule.quote_provider.is_some() || !enabled.is_empty()
}

async fn save_report(store: &Store, report: Report) {
    if let Err(e) = store
        .db
        .conn
        .execute_raw(sql(
            &store.db.conn,
            "UPDATE integration_schedule SET last_run=? WHERE portfolio_id=?",
            [report.completed().into(), store.db.id.into()],
        ))
        .await
    {
        eprintln!("[연동] 결과 기록 실패: {e}");
    }
}

pub async fn start(store: Arc<Store>) -> Result<()> {
    let lock = store
        .sync
        .clone()
        .try_lock_owned()
        .context("동기화가 이미 진행 중입니다")?;
    let saved = load_schedule(&store).await?;
    let enabled = enabled_brokers(&store).await?;
    ensure!(
        has_work(&saved.schedule, &enabled),
        "조회 API를 선택하거나 증권사의 보유종목 조회를 켜 주세요"
    );
    tokio::spawn(async move {
        let _lock = lock;
        let mut report = Report::default();
        perform(&store, saved.schedule, enabled, &mut report).await;
        save_report(&store, report).await;
    });
    Ok(())
}

pub async fn schedule_loop(stores: &Portfolios, mut shutdown: rocket::Shutdown) {
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break,
            _ = tick.tick() => {
                if let Err(e) = scheduled::run(stores, shutdown.clone()).await {
                    eprintln!("[연동] 자동 조회 확인 실패: {e}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retired_providers_are_excluded_from_status_and_scheduling() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("portfolio.db");
        let store = Store::new(crate::db::connect(&path).await?, &path);
        let db = &store.db.conn;
        db.execute_unprepared(
            "INSERT INTO integration_schedule (portfolio_id, interval_hours, active_since, quote_provider)
             VALUES (0, 24, 0, 'kiwoom');
             INSERT INTO integration_connections (portfolio_id, provider, sealed, sync_holdings)
             VALUES (0, 'samsungpop', X'01', TRUE);",
        ).await?;

        let status = status(&store).await?;
        assert!(status["schedule"]["quote_provider"].is_null());
        assert_eq!(status["connections"], json!({}));
        let saved = load_schedule(&store).await?;
        assert!(!has_work(&saved.schedule, &enabled_brokers(&store).await?));
        assert!(db.query_one_raw(store.db.statement(
            "SELECT 1 FROM integration_connections WHERE portfolio_id=? AND provider='samsungpop'",
        )).await?.is_some());
        Ok(())
    }

    #[test]
    fn schedules_are_anchored_to_korean_midnight() {
        let timestamp = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        let monday = timestamp("2026-12-07T00:00:00+09:00");
        let thursday_noon = timestamp("2026-12-10T12:00:00+09:00");
        let thursday_midnight = timestamp("2026-12-10T00:00:00+09:00");
        let afternoon = timestamp("2026-12-10T15:38:00+09:00");
        assert_eq!(current_slot(afternoon, 12), thursday_noon.timestamp());
        assert_eq!(current_slot(afternoon, 24), thursday_midnight.timestamp());
        assert_eq!(current_slot(afternoon, 168), monday.timestamp());
    }
}
