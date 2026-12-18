//! 같은 확인 시점에 예약이 도래한 원장끼리 환율과 현재가 응답을 재사용한다.
use std::{
    collections::{BTreeSet, HashSet},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use rand::seq::SliceRandom;
use sea_orm::{ConnectionTrait, DatabaseConnection};
use tokio::{sync::OwnedMutexGuard, time::Instant};

use super::{
    Report, SavedSchedule, brokers, current_slot, enabled_brokers, has_work, load_schedule, market,
    record_holdings, sql,
};
use crate::family::{Portfolios, Store};

const LEASE_SECONDS: i64 = 60;
const LEASE_RENEWAL: Duration = Duration::from_secs(15);

struct Job {
    store: Arc<Store>,
    saved: SavedSchedule,
    slot: i64,
    enabled: Vec<String>,
    report: Report,
    priced_holding_ids: HashSet<i64>,
    required_fx: BTreeSet<String>,
    _lock: OwnedMutexGuard<()>,
}

impl Job {
    async fn due(store: Arc<Store>, now: DateTime<Utc>) -> Result<Option<Self>> {
        let Ok(lock) = store.sync.clone().try_lock_owned() else {
            return Ok(None);
        };
        let saved = load_schedule(&store).await?;
        let slot = current_slot(now, saved.schedule.interval_hours);
        if slot <= saved.last_slot || slot <= saved.active_since {
            return Ok(None);
        }
        let enabled = enabled_brokers(&store).await?;
        Ok(has_work(&saved.schedule, &enabled).then_some(Self {
            store,
            saved,
            slot,
            enabled,
            report: Report::default(),
            priced_holding_ids: HashSet::new(),
            required_fx: BTreeSet::new(),
            _lock: lock,
        }))
    }

    async fn still_due(&self) -> Result<bool> {
        let saved = load_schedule(&self.store).await?;
        Ok(self.slot > saved.last_slot
            && self.saved.active_since == saved.active_since
            && self.saved.schedule == saved.schedule)
    }

    async fn complete(self, lease: &RunLease) -> Result<bool> {
        let db = &self.store.db.conn;
        // 실행권 확인과 회차·결과 저장을 같은 쓰기에서 수행한다.
        let result = db
            .execute_raw(sql(
                db,
                "UPDATE integration_schedule SET last_slot=?,last_run=? WHERE portfolio_id=?
                 AND last_slot<? AND active_since=?
                 AND EXISTS (SELECT 1 FROM integration_run_lease
                     WHERE id=1 AND holder=? AND expires_at>?)",
                [
                    self.slot.into(),
                    self.report.completed().into(),
                    self.store.db.id.into(),
                    self.slot.into(),
                    self.saved.active_since.into(),
                    lease.holder.as_str().into(),
                    Utc::now().timestamp().into(),
                ],
            ))
            .await?;
        Ok(result.rows_affected() == 1)
    }
}

struct RunLease {
    db: DatabaseConnection,
    holder: String,
}

impl RunLease {
    async fn acquire(db: &DatabaseConnection, now: i64) -> Result<Option<Self>> {
        let holder = format!("{:032x}", rand::random::<u128>());
        let changed = db.execute_raw(sql(
            db,
            "UPDATE integration_run_lease SET holder=?,expires_at=? WHERE id=1 AND expires_at<=?",
            [holder.as_str().into(), (now + LEASE_SECONDS).into(), now.into()],
        )).await?.rows_affected();
        Ok((changed == 1).then(|| Self {
            db: db.clone(),
            holder,
        }))
    }

    async fn renew(&self, now: i64) -> Result<()> {
        let changed = self.db.execute_raw(sql(
            &self.db,
            "UPDATE integration_run_lease SET expires_at=? WHERE id=1 AND holder=? AND expires_at>?",
            [(now + LEASE_SECONDS).into(), self.holder.as_str().into(), now.into()],
        )).await?.rows_affected();
        ensure!(changed == 1, "자동 조회 실행권이 만료되었습니다");
        Ok(())
    }

    async fn keep_alive(&self) -> Result<()> {
        let mut tick = tokio::time::interval_at(Instant::now() + LEASE_RENEWAL, LEASE_RENEWAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            self.renew(Utc::now().timestamp()).await?;
        }
    }

    async fn release(&self) -> Result<()> {
        self.db
            .execute_raw(sql(
                &self.db,
                "UPDATE integration_run_lease SET expires_at=0 WHERE id=1 AND holder=?",
                [self.holder.as_str().into()],
            ))
            .await?;
        Ok(())
    }
}

pub(super) async fn run(stores: &Portfolios, mut shutdown: rocket::Shutdown) -> Result<()> {
    let now = Utc::now();
    let mut due = Vec::new();
    for store in stores.integration_stores().await? {
        match Job::due(store, now).await {
            Ok(Some(job)) => due.push(job),
            Ok(None) => {}
            Err(e) => eprintln!("[연동] 원장 자동 조회 확인 실패: {e}"),
        }
    }
    let Some(first) = due.first() else {
        return Ok(());
    };
    let Some(lease) = RunLease::acquire(&first.store.db.conn, Utc::now().timestamp()).await? else {
        return Ok(());
    };
    let result = tokio::select! {
        biased;
        _ = &mut shutdown => Ok(()),
        result = lease.keep_alive() => result,
        result = run_jobs(due, &lease) => result,
    };
    let released = lease.release().await;
    result.and(released)
}

async fn run_jobs(due: Vec<Job>, lease: &RunLease) -> Result<()> {
    let mut jobs = Vec::with_capacity(due.len());
    // 실행권을 얻기 전에 읽은 예약을 다시 확인한다.
    for job in due {
        match job.still_due().await {
            Ok(true) => jobs.push(job),
            Ok(false) => {}
            Err(e) => eprintln!("[연동] 원장 자동 조회 확인 실패: {e}"),
        }
    }
    let mut prices = market::Prices::new();
    let mut first_pass = Vec::new();
    for (index, job) in jobs.iter_mut().enumerate() {
        for provider in &job.enabled {
            let defer_fx = job.saved.schedule.fx_provider.is_some();
            match brokers::sync(&job.store, provider, Some(&mut prices), defer_fx).await {
                Ok(result) => {
                    job.required_fx
                        .extend(result.pending_currencies().map(str::to_owned));
                    first_pass.push((index, provider.clone(), result));
                }
                Err(e) => job
                    .report
                    .errors
                    .push(format!("보유종목 ({provider}) · {e}")),
            }
        }
    }

    refresh_fx(&mut jobs).await;
    for (index, provider, mut result) in first_pass {
        let job = &mut jobs[index];
        result.apply_pending(&job.store).await;
        job.priced_holding_ids
            .extend(result.priced_holding_ids.drain(..));
        record_holdings(&mut job.report, &provider, result);
    }

    refresh_quotes(&mut jobs, &mut prices).await;
    for job in jobs {
        if let Err(e) = job.complete(lease).await {
            eprintln!("[연동] 자동 조회 결과 기록 실패: {e}");
        }
    }
    Ok(())
}

async fn held_currencies(store: &Store) -> Result<Vec<String>> {
    let rows = store.db.conn.query_all_raw(store.db.statement(
        "SELECT DISTINCT currency FROM portfolio_holdings WHERE portfolio_id=? AND currency<>'KRW'",
    )).await?;
    Ok(rows
        .into_iter()
        .map(|row| row.try_get_by_index(0))
        .collect::<Result<Vec<_>, _>>()?)
}

async fn collect_fx_rates(
    sources: impl IntoIterator<Item = impl Future<Output = Result<Option<market::FxRates>>>>,
    required: &BTreeSet<String>,
) -> Result<market::FxRates> {
    let mut rates = market::FxRates::new();
    let mut last_error = anyhow!("연결된 환율 조회 수단을 찾을 수 없습니다");
    for source in sources {
        match source.await {
            Ok(Some(response)) if rates.is_empty() => rates = response,
            Ok(Some(response)) => {
                for (currency, rate) in response {
                    if required.contains(&currency) {
                        rates.entry(currency).or_insert(rate);
                    }
                }
            }
            Ok(None) => continue,
            Err(e) => {
                last_error = e;
                continue;
            }
        }
        if !rates.is_empty() && required.iter().all(|currency| rates.contains_key(currency)) {
            break;
        }
    }
    if rates.is_empty() {
        Err(last_error)
    } else {
        Ok(rates)
    }
}

async fn refresh_fx(jobs: &mut [Job]) {
    let mut candidates: Vec<_> = jobs
        .iter()
        .enumerate()
        .filter_map(|(index, job)| Some((index, job.saved.schedule.fx_provider.clone()?)))
        .collect();
    let mut required = BTreeSet::new();
    for (index, _) in &candidates {
        let job = &mut jobs[*index];
        match held_currencies(&job.store).await {
            Ok(currencies) => job.required_fx.extend(currencies),
            Err(e) => job
                .report
                .errors
                .push(format!("환율 · 보유 통화를 확인할 수 없습니다 · {e}")),
        }
        required.extend(job.required_fx.iter().cloned());
    }
    candidates.shuffle(&mut rand::rng());
    let sources = candidates.into_iter().map(|(index, provider)| {
        let store = &jobs[index].store;
        async move {
            let context = || format!("({provider})");
            if market::fx_configured(store, &provider)
                .await
                .with_context(context)?
            {
                Ok(Some(
                    market::fetch_fx(store, &provider)
                        .await
                        .with_context(context)?,
                ))
            } else {
                Ok(None)
            }
        }
    });
    let rates = collect_fx_rates(sources, &required).await;

    for job in jobs
        .iter_mut()
        .filter(|job| job.saved.schedule.fx_provider.is_some())
    {
        match &rates {
            Ok(rates) => {
                match market::save_fx(&job.store, rates.clone()).await {
                    Ok(count) => job.report.fx_rates = count,
                    Err(e) => job.report.errors.push(format!("환율 · {e}")),
                }
                let missing: Vec<_> = job
                    .required_fx
                    .iter()
                    .filter(|currency| !rates.contains_key(*currency))
                    .map(String::as_str)
                    .collect();
                if !missing.is_empty() {
                    job.report.errors.push(format!(
                        "환율 · 이번 회차에 조회하지 못한 통화 · {}",
                        missing.join(", ")
                    ));
                }
            }
            Err(e) => job.report.errors.push(format!("환율 · {e:#}")),
        }
    }
}

async fn refresh_quotes(jobs: &mut [Job], prices: &mut market::Prices) {
    let mut targets = Vec::new();
    let mut remaining = BTreeSet::new();
    let mut sources = Vec::new();
    for (index, job) in jobs.iter_mut().enumerate() {
        let Some(provider) = job.saved.schedule.quote_provider.as_deref() else {
            continue;
        };
        sources.push(index);
        match market::pending_quotes(&job.store, &job.priced_holding_ids).await {
            Ok((mut stocks, invalid)) => {
                stocks.retain(|stock| stock.target.supported_by(provider));
                for stock in &stocks {
                    if !prices.contains_key(&stock.target) {
                        remaining.insert(stock.target.clone());
                    }
                }
                targets.push((index, stocks, invalid));
            }
            Err(e) => job.report.errors.push(format!("현재가 · {e}")),
        }
    }

    sources.shuffle(&mut rand::rng());
    for index in sources {
        let job = &mut jobs[index];
        if remaining.is_empty() {
            break;
        }
        let provider = job.saved.schedule.quote_provider.as_deref().unwrap();
        if !remaining.iter().any(|target| target.supported_by(provider)) {
            continue;
        }
        let client = match market::QuoteClient::new(&job.store, provider).await {
            Ok(client) => client,
            Err(e) => {
                job.report.errors.push(format!("현재가 ({provider}) · {e}"));
                continue;
            }
        };
        for target in remaining
            .iter()
            .filter(|target| target.supported_by(provider))
        {
            if let Ok(price) = client.fetch(target).await {
                prices.insert(target.clone(), price);
            }
        }
        remaining.retain(|target| !prices.contains_key(target));
    }

    for (index, stocks, invalid) in targets {
        let job = &mut jobs[index];
        let failed = invalid
            + stocks
                .iter()
                .filter(|stock| !prices.contains_key(&stock.target))
                .count();
        if failed > 0 {
            job.report.errors.push(format!(
                "현재가 · {failed}개 종목의 시세를 확인할 수 없습니다"
            ));
        }
        match market::save_shared_quotes(&job.store, stocks, prices, &job.priced_holding_ids).await
        {
            Ok(count) => job.report.prices = count,
            Err(e) => job.report.errors.push(format!("현재가 · {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, model, portfolio_db, xlsx_import::ParsedHolding};
    use std::{cell::Cell, collections::BTreeMap};

    #[tokio::test]
    async fn round_reuses_prices_for_watchlists_and_only_unpriced_holdings() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("integration.db");
        let default = db::connect(&path).await.unwrap();
        let conn = &default.conn;
        let mut jobs = Vec::new();
        let now = DateTime::parse_from_rfc3339("2026-12-14T12:00:00+09:00")
            .unwrap()
            .to_utc();
        for (id, symbol, provider) in [
            (0_i64, "005930", Some("kb")),
            (1, "005930.KS", Some("kb")),
            (2, "005930", None),
            (3, "005930", Some("kb")),
        ] {
            let ledger = portfolio_db::PortfolioDb::new(conn.clone(), id);
            if id != 0 {
                conn.execute_raw(ledger.statement("INSERT INTO portfolios(id) VALUES (?)"))
                    .await
                    .unwrap();
                portfolio_db::initialize(conn, id).await.unwrap();
            }
            conn.execute_raw(sql(
                conn,
                "INSERT INTO portfolio_stocks(portfolio_id,id,name,symbol,asset_class) VALUES (?,1,?,?,'equity')",
                [id.into(), symbol.into(), symbol.into()],
            )).await.unwrap();
            conn.execute_raw(sql(
                conn,
                "INSERT INTO integration_schedule(portfolio_id,interval_hours,fx_provider,quote_provider,active_since)
                 VALUES (?,12,?,?,0)",
                [id.into(), (id == 2).then_some("hana".to_owned()).into(), provider.map(str::to_owned).into()],
            )).await.unwrap();
            if matches!(id, 0 | 3) {
                conn.execute_raw(ledger.statement(
                    "INSERT INTO portfolio_holdings(portfolio_id,id,stock_id,currency,quantity,price,market_value)
                     VALUES (?,1,1,'KRW',2,110,220)",
                )).await.unwrap();
            }
            if id == 0 {
                conn.execute_raw(ledger.statement(
                    "INSERT INTO portfolio_holdings(portfolio_id,id,stock_id,currency,quantity,price,market_value)
                     VALUES (?,2,1,'KRW',3,70,210)",
                )).await.unwrap();
            }
            let mut job = Job::due(Arc::new(Store::new(ledger, &path)), now)
                .await
                .unwrap()
                .unwrap();
            if matches!(id, 0 | 3) {
                job.priced_holding_ids.insert(1);
            }
            jobs.push(job);
        }

        let mut prices = market::Prices::new();
        market::remember_holding_prices(
            &mut prices,
            "kb",
            &[ParsedHolding {
                name: "삼성전자".into(),
                symbol: Some("005930".into()),
                currency: "KRW".into(),
                quantity: Some(2.0),
                price: Some(100.0),
                market_value: 200.0,
                cost_basis: None,
                purchase_amount: None,
                unrealized_gain: None,
                return_rate: None,
                asset_class: None,
                sector_name: None,
                strategy_tags: Vec::new(),
            }],
        );
        refresh_quotes(&mut jobs, &mut prices).await;

        let reports: Vec<_> = jobs.iter().map(|job| job.report.prices).collect();
        assert_eq!(reports, [1, 1, 0, 0]);
        assert!(jobs.iter().all(|job| job.report.errors.is_empty()));
        let holdings = model::load_holdings(&jobs[0].store.db).await.unwrap();
        assert_eq!(holdings[0].price, Some(110.0));
        assert_eq!(holdings[1].price, Some(100.0));
        assert_eq!(holdings[1].market_value, 300.0);
        for job in &jobs {
            let row = conn
                .query_one_raw(
                    job.store
                        .db
                        .statement("SELECT price,source FROM stock_quotes WHERE portfolio_id=?"),
                )
                .await
                .unwrap();
            if matches!(job.store.db.id, 0 | 1) {
                let row = row.unwrap();
                assert_eq!(row.try_get_by_index::<f64>(0).unwrap(), 100.0);
                assert_eq!(row.try_get_by_index::<String>(1).unwrap(), "kb");
            } else {
                assert!(row.is_none());
            }
        }
    }

    #[tokio::test]
    async fn fx_falls_back_until_required_currencies_are_available() {
        let required = BTreeSet::from(["JPY".into(), "USD".into()]);
        let partial = BTreeMap::from([("USD".into(), 1400.0)]);
        let supplemental = BTreeMap::from([
            ("USD".into(), 1500.0),
            ("JPY".into(), 9.0),
            ("EUR".into(), 1650.0),
        ]);
        let complete = BTreeMap::from([("USD".into(), 1400.0), ("JPY".into(), 9.0)]);
        let calls = Cell::new(0);
        let sources = [
            Err(anyhow!("연결 실패")),
            Ok(Some(partial)),
            Ok(Some(supplemental)),
            Ok(Some(complete.clone())),
        ]
        .into_iter()
        .map(|result| {
            let calls = &calls;
            async move {
                calls.set(calls.get() + 1);
                result
            }
        });
        assert_eq!(
            collect_fx_rates(sources, &required).await.unwrap(),
            complete
        );
        assert_eq!(calls.get(), 3);

        let sources = [Ok(Some(complete.clone())), Err(anyhow!("예비 공급자"))]
            .into_iter()
            .map(|result| {
                let calls = &calls;
                async move {
                    calls.set(calls.get() + 1);
                    result
                }
            });
        assert_eq!(
            collect_fx_rates(sources, &required).await.unwrap(),
            complete
        );
        assert_eq!(calls.get(), 4);
    }

    #[tokio::test]
    async fn expired_lease_recovers_only_unfinished_portfolios() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("integration.db");
        let default = db::connect(&path).await.unwrap();
        let conn = &default.conn;
        conn.execute_unprepared("INSERT INTO portfolios(id) VALUES (1)")
            .await
            .unwrap();
        conn.execute_unprepared(
            "INSERT INTO integration_schedule (portfolio_id,interval_hours,quote_provider,active_since)
             VALUES (0,12,'kb',0),(1,12,'kb',0)",
        ).await.unwrap();
        let now = Utc::now();
        let completed_store = Arc::new(Store::new(default.clone(), &path));
        let interrupted_store = Arc::new(Store::new(
            portfolio_db::PortfolioDb::new(conn.clone(), 1),
            &path,
        ));
        let completed_job = Job::due(completed_store, now).await.unwrap().unwrap();
        let interrupted_job = Job::due(interrupted_store, now).await.unwrap().unwrap();
        let lease = RunLease::acquire(conn, now.timestamp())
            .await
            .unwrap()
            .unwrap();
        assert!(completed_job.complete(&lease).await.unwrap());

        lease.renew(now.timestamp() + 15).await.unwrap();
        let restarted_db = db::connect(&path).await.unwrap();
        let restarted = &restarted_db.conn;
        assert!(
            RunLease::acquire(restarted, now.timestamp() + LEASE_SECONDS)
                .await
                .unwrap()
                .is_none()
        );
        let new_lease = RunLease::acquire(restarted, now.timestamp() + LEASE_SECONDS + 15)
            .await
            .unwrap()
            .unwrap();
        assert!(!interrupted_job.complete(&lease).await.unwrap());
        lease.release().await.unwrap();
        assert!(
            RunLease::acquire(conn, now.timestamp() + LEASE_SECONDS + 16)
                .await
                .unwrap()
                .is_none()
        );

        let completed = Arc::new(Store::new(restarted_db.clone(), &path));
        assert!(Job::due(completed, now).await.unwrap().is_none());
        let interrupted = Arc::new(Store::new(
            portfolio_db::PortfolioDb::new(restarted.clone(), 1),
            &path,
        ));
        let retry = Job::due(interrupted.clone(), now).await.unwrap().unwrap();
        assert!(
            load_schedule(&interrupted)
                .await
                .unwrap()
                .last_run
                .is_none()
        );
        assert!(retry.complete(&new_lease).await.unwrap());
        assert!(
            load_schedule(&interrupted)
                .await
                .unwrap()
                .last_run
                .is_some()
        );
        assert!(Job::due(interrupted, now).await.unwrap().is_none());
        new_lease.release().await.unwrap();
    }
}
