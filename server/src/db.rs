//! SQLite/MySQL 연결(SeaORM)과 스키마 마이그레이션.
//!
//! 웹 서버와 stdio MCP 프로세스가 같은 파일을 동시에 열 수 있도록 WAL + busy_timeout을 켠다.
//! 쓰기 트랜잭션이 "읽고 나서 쓰기"를 하므로 프로세스 안에서는 연결을 1개로 두어 직렬화한다
//! (여러 연결이 동시에 쓰기로 승격하면 SQLITE_BUSY가 날 수 있다).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::Url;

use crate::db_merge;
mod stock_master;

pub(crate) const SQLITE_VERSION: i64 = 24;
use sea_orm::sqlx::sqlite::SqliteJournalMode;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, DbErr, RuntimeErr,
    SqliteTransactionMode, Statement, TransactionOptions, TransactionTrait,
};

/// 스키마 버전은 PRAGMA user_version에 기록한다. 변경 시 SQL 파일을 추가하고 여기에 등록한다.
const LEGACY_SQLITE_MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"), // user_version 1
    include_str!("../migrations/002_accounts.sql"), // user_version 2: 계좌 테이블, holdings.account_id
    include_str!("../migrations/003_holding_details.sql"), // user_version 3: 매입단가, 매입금액, 평가손익, 수익률
    include_str!("../migrations/004_stocks.sql"), // user_version 4: stocks 마스터 테이블과 holdings 원장 분리
    include_str!("../migrations/005_kb_connection.sql"),
    include_str!("../migrations/006_members.sql"),
    include_str!("../migrations/007_mcp_tokens.sql"),
    include_str!("../migrations/008_mcp_oauth.sql"),
];

#[derive(Clone, serde::Deserialize)]
#[serde(try_from = "String")]
pub enum DatabaseTarget {
    Sqlite(PathBuf),
    Mysql(Url),
}

impl TryFrom<String> for DatabaseTarget {
    type Error = anyhow::Error;

    fn try_from(value: String) -> Result<Self> {
        if value.starts_with("mysql://") {
            let url = Url::parse(&value).context("MySQL URL 형식 오류")?;
            let name = url.path().trim_start_matches('/');
            ensure!(
                url.host().is_some()
                    && !name.is_empty()
                    && name.len() <= 64
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    && url.path() == format!("/{name}"),
                "MySQL DB 이름은 영문, 숫자, 밑줄, 하이픈 1~64자로 지정하세요"
            );
            Ok(Self::Mysql(url))
        } else {
            ensure!(
                !value.is_empty() && !value.contains("://"),
                "SQLite 파일 경로나 mysql:// URL을 지정하세요"
            );
            Ok(Self::Sqlite(value.into()))
        }
    }
}

impl std::fmt::Display for DatabaseTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(path) => write!(f, "{}", path.display()),
            Self::Mysql(url) => write!(f, "MySQL ({})", &url.path()[1..]),
        }
    }
}

impl DatabaseTarget {
    pub fn key_anchor(&self, mysql_key_dir: &Path) -> PathBuf {
        match self {
            Self::Sqlite(path) => path.clone(),
            Self::Mysql(url) => mysql_key_dir.join(&url.path()[1..]),
        }
    }

    /// KB key files keep their original paths across the database migration.
    pub fn member_key_anchor(&self, mysql_key_dir: &Path, key: &str) -> PathBuf {
        let mut path = self.key_anchor(mysql_key_dir).into_os_string();
        path.push(".members");
        PathBuf::from(path).join(format!("{key}.db"))
    }

    pub async fn connect(&self) -> Result<DatabaseConnection> {
        match self {
            Self::Sqlite(path) => {
                let db = sqlite_pool(path, true).await?;
                migrate_sqlite(&db, self).await?;
                Ok(db)
            }
            Self::Mysql(url) => {
                let db = mysql_pool(url).await?;
                migrate_mysql(&db, self).await?;
                Ok(db)
            }
        }
    }

    pub(crate) async fn open_legacy_member(&self, key: &str) -> Result<DatabaseConnection> {
        ensure!(
            key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
            "개인 원장 키 형식 오류"
        );
        match self {
            Self::Sqlite(_) => {
                sqlite_pool(&self.member_key_anchor(Path::new(""), key), false).await
            }
            Self::Mysql(url) => {
                let mut member_url = url.clone();
                member_url.set_path(&format!("{}_p_{key}", &url.path()[1..]));
                mysql_pool(&member_url).await
            }
        }
    }
}

async fn mysql_pool(url: &Url) -> Result<DatabaseConnection> {
    let mut options = ConnectOptions::new(url.as_str());
    options
        .max_connections(1)
        .min_connections(0)
        .sqlx_logging(false)
        .map_sqlx_mysql_pool_opts(|pool| {
            pool.after_connect(|conn, _| {
                Box::pin(async move {
                    // A CLI process and the server can both read then update the same ledger.
                    sea_orm::sqlx::query("SET SESSION TRANSACTION ISOLATION LEVEL SERIALIZABLE")
                        .execute(conn)
                        .await?;
                    Ok(())
                })
            })
        });
    Database::connect(options).await.context("MySQL 연결 실패")
}

async fn mysql_version(db: &impl ConnectionTrait) -> Result<i32> {
    let version = db
        .query_one_raw(Statement::from_string(
            DbBackend::MySql,
            "SELECT COALESCE(MAX(version),0) FROM schema_migrations",
        ))
        .await?
        .context("MySQL 스키마 버전을 읽을 수 없습니다")?;
    Ok(version.try_get_by_index(0)?)
}

// MySQL은 DDL을 별도로 커밋한다. 버전 기록 전 중단되면 이미 추가된 컬럼을 허용한다.
async fn mysql_add_column(db: &DatabaseConnection, sql: &str) -> Result<()> {
    match db.execute_unprepared(sql).await {
        Ok(_) => Ok(()),
        Err(DbErr::Exec(RuntimeErr::SqlxError(err)))
            if err.as_database_error().and_then(|err| err.code()).as_deref() == Some("42S21") => Ok(()),
        Err(err) => Err(err.into()),
    }
}

async fn migrate_mysql_through_stock_master(db: &DatabaseConnection, target: &DatabaseTarget) -> Result<i32> {
    db.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version INT PRIMARY KEY) ENGINE=InnoDB",
    )
    .await?;
    let version = mysql_version(db).await?;
    if version < 3 {
        migrate_mysql_portfolios(db, target, version).await?;
    }
    if version < 4 {
        db.execute_unprepared(include_str!("../migrations/mysql/004_integrations.sql")).await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (4)").await?;
    }
    if version < 5 {
        mysql_add_column(db, include_str!("../migrations/mysql/005_account_sync.sql")).await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (5)").await?;
    }
    if version < 6 {
        mysql_add_column(db, include_str!("../migrations/mysql/006_stock_sector_allocations.sql")).await?;
        let txn = db.begin().await?;
        if txn.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (6)").await?.rows_affected() > 0 {
            migrate_stock_sector_allocations(&txn).await?;
        }
        txn.commit().await?;
    }
    if version < 7 {
        db.execute_unprepared(include_str!("../migrations/mysql/007_integration_lease.sql"))
            .await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (7)").await?;
    }
    if version < 8 {
        mysql_add_column(db, include_str!("../migrations/mysql/008_sector_benchmarks.sql")).await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (8)").await?;
    }
    if version < 9 {
        mysql_add_column(db, include_str!("../migrations/mysql/009_family_classification.sql")).await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (9)").await?;
    }
    if version < 10 {
        for ddl in include_str!("../migrations/mysql/010_mcp_family_read.sql").lines() {
            mysql_add_column(db, ddl).await?;
        }
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (10)").await?;
    }
    if version < 11 {
        db.execute_unprepared(include_str!("../migrations/mysql/011_family_strategies.sql")).await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (11)").await?;
    }
    if version < 12 {
        for ddl in include_str!("../migrations/mysql/012_stock_parents.sql").split(';').map(str::trim).filter(|s| !s.is_empty()) {
            mysql_add_column(db, ddl).await?;
        }
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (12)").await?;
    }
    if version < 13 {
        stock_master::mysql(db).await?;
    }
    Ok(version.max(13))
}

async fn migrate_mysql(db: &DatabaseConnection, target: &DatabaseTarget) -> Result<()> {
    let version = migrate_mysql_through_stock_master(db, target).await?;
    if version < 14 {
        db.execute_unprepared(include_str!("../migrations/mysql/014_stock_mappings.sql")).await?;
        let txn = db.begin().await?;
        if txn.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (14)").await?.rows_affected() > 0 {
            backfill_stock_mappings(&txn).await?;
        }
        txn.commit().await?;
    }
    if version < 15 {
        db.execute_unprepared(include_str!("../migrations/mysql/015_alias_events.sql")).await?;
        let txn = db.begin().await?;
        if txn.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (15)").await?.rows_affected() > 0 {
            backfill_alias_events(&txn).await?;
        }
        txn.commit().await?;
    }
    if version < 16 {
        db.execute_unprepared(include_str!("../migrations/mysql/016_stock_events.sql")).await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (16)").await?;
    }
    if version < 17 {
        db.execute_unprepared(include_str!("../migrations/mysql/017_stock_listings.sql")).await?;
        let txn = db.begin().await?;
        if txn.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (17)").await?.rows_affected() > 0 {
            crate::stock_listings::backfill(&txn).await?;
        }
        txn.commit().await?;
    }
    if version < 18 {
        db.execute_unprepared(include_str!("../migrations/mysql/018_family_stock_links.sql")).await?;
        let txn = db.begin().await?;
        if txn.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (18)").await?.rows_affected() > 0 {
            backfill_family_stock_links(&txn).await?;
        }
        txn.commit().await?;
    }
    Ok(())
}

async fn migrate_mysql_portfolios(db: &DatabaseConnection, target: &DatabaseTarget, version: i32) -> Result<()> {
    if version == 0 {
        db.execute_unprepared(include_str!("../migrations/mysql/bootstrap_users.sql"))
            .await?;
    }
    if version < 2 {
        db.execute_unprepared(include_str!("../migrations/mysql/002_mcp_oauth.sql"))
            .await?;
    }
    db.execute_unprepared(include_str!("../migrations/mysql/003_portfolios.sql"))
        .await?;
    let txn = db.begin().await?;
    // Existing installations have a settings row in the original database.
    // Schema version 3 and all copied data are committed together.
    db_merge::migrate(&txn, target, version != 0).await?;
    txn.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (3)")
        .await?;
    txn.commit().await?;
    Ok(())
}

#[cfg(test)]
pub async fn connect(path: &Path) -> Result<crate::portfolio_db::PortfolioDb> {
    let db = DatabaseTarget::Sqlite(path.into()).connect().await?;
    Ok(crate::portfolio_db::PortfolioDb::default_portfolio(db))
}

async fn sqlite_pool(path: &Path, create: bool) -> Result<DatabaseConnection> {
    if create && let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("DB 디렉터리 생성 실패: {}", dir.display()))?;
    }
    let file = path.to_path_buf();
    let mut options = ConnectOptions::new("sqlite://unused");
    options
        .max_connections(1)
        .min_connections(1)
        .sqlx_logging(false)
        .map_sqlx_sqlite_opts(move |o| {
            let o = o
                .filename(&file)
                .create_if_missing(create)
                .foreign_keys(true)
                .busy_timeout(Duration::from_secs(5));
            if create {
                o.journal_mode(SqliteJournalMode::Wal)
            } else {
                o.read_only(true)
            }
        });
    Database::connect(options)
        .await
        .with_context(|| format!("DB 열기 실패: {}", path.display()))
}

async fn sqlite_version(db: &impl ConnectionTrait) -> Result<i64> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "PRAGMA user_version",
        ))
        .await?
        .context("PRAGMA user_version 조회 실패")?;
    Ok(row.try_get_by_index(0)?)
}

async fn migrate_sqlite(db: &DatabaseConnection, target: &DatabaseTarget) -> Result<()> {
    if sqlite_version(db).await? >= SQLITE_VERSION {
        return Ok(());
    }
    let txn = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    let version = sqlite_version(&txn).await?;
    if version < 9 {
        txn.execute_unprepared(include_str!("../migrations/009_portfolios.sql"))
            .await?;
        // Fresh databases need the auth tables only. Older databases first upgrade
        // their original portfolio schema so all source columns can be copied.
        let start = if version == 0 { 5 } else { version as usize };
        for (idx, sql) in LEGACY_SQLITE_MIGRATIONS.iter().enumerate().skip(start) {
            txn.execute_unprepared(sql)
                .await
                .with_context(|| format!("스키마 마이그레이션 v{} 실패", idx + 1))?;
        }
        db_merge::migrate(&txn, target, version != 0).await?;
        txn.execute_unprepared("PRAGMA user_version = 9").await?;
    }
    if version < 10 {
        txn.execute_unprepared(include_str!("../migrations/010_integrations.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 10").await?;
    }
    if version < 11 {
        txn.execute_unprepared(include_str!("../migrations/011_account_sync.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 11").await?;
    }
    if version < 12 {
        txn.execute_unprepared(include_str!("../migrations/012_stock_sector_allocations.sql")).await?;
        migrate_stock_sector_allocations(&txn).await?;
        txn.execute_unprepared("PRAGMA user_version = 12").await?;
    }
    if version < 13 {
        txn.execute_unprepared(include_str!("../migrations/013_integration_lease.sql"))
            .await?;
        txn.execute_unprepared("PRAGMA user_version = 13").await?;
    }
    if version < 14 {
        txn.execute_unprepared(include_str!("../migrations/014_sector_benchmarks.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 14").await?;
    }
    if version < 15 {
        txn.execute_unprepared(include_str!("../migrations/015_family_classification.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 15").await?;
    }
    if version < 16 {
        txn.execute_unprepared(include_str!("../migrations/016_mcp_family_read.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 16").await?;
    }
    if version < 17 {
        txn.execute_unprepared(include_str!("../migrations/017_family_strategies.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 17").await?;
    }
    if version < 18 {
        txn.execute_unprepared(include_str!("../migrations/018_stock_parents.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 18").await?;
    }
    if version < 19 {
        stock_master::sqlite(&txn).await?;
    }
    if version < 20 {
        txn.execute_unprepared(include_str!("../migrations/020_stock_mappings.sql")).await?;
        backfill_stock_mappings(&txn).await?;
        txn.execute_unprepared("PRAGMA user_version = 20").await?;
    }
    if version < 21 {
        txn.execute_unprepared(include_str!("../migrations/021_alias_events.sql")).await?;
        backfill_alias_events(&txn).await?;
        txn.execute_unprepared("PRAGMA user_version = 21").await?;
    }
    if version < 22 {
        txn.execute_unprepared(include_str!("../migrations/022_stock_events.sql")).await?;
        txn.execute_unprepared("PRAGMA user_version = 22").await?;
    }
    if version < 23 {
        txn.execute_unprepared(include_str!("../migrations/023_stock_listings.sql")).await?;
        crate::stock_listings::backfill(&txn).await?;
        txn.execute_unprepared("PRAGMA user_version = 23").await?;
    }
    if version < 24 {
        txn.execute_unprepared(include_str!("../migrations/024_family_stock_links.sql")).await?;
        backfill_family_stock_links(&txn).await?;
        txn.execute_unprepared("PRAGMA user_version = 24").await?;
    }
    txn.commit().await?;
    Ok(())
}

// 예전 가족 전용 분류는 이름만 저장했다. 같은 가족 안에서 양쪽 모두 일대일인 경우에만
// 기존 분류를 이어 쓰며, 여러 사람의 동명 주식과 잔고가 없는 분류는 추정하지 않는다.
async fn backfill_family_stock_links(txn: &sea_orm::DatabaseTransaction) -> Result<()> {
    use crate::{model::HOLDING_EPSILON, stock_catalog::sql};
    use std::collections::HashMap;
    let rows = txn.query_all_raw(sql(txn,
        "SELECT a.portfolio_id, a.id AS stock_id, u.id AS member, b.id AS original
         FROM portfolio_stocks a
         JOIN portfolio_stock_sources x ON x.portfolio_id=a.portfolio_id AND x.stock_id=a.id
         JOIN portfolios mine ON mine.id=a.portfolio_id JOIN users me ON me.id=mine.user_id
         JOIN users u ON COALESCE(u.parent_id,u.id)=COALESCE(me.parent_id,me.id) AND u.id<>me.id
         JOIN portfolios p ON p.user_id=u.id
         JOIN portfolio_stocks b ON b.portfolio_id=p.id
         JOIN portfolio_stock_sources y ON y.portfolio_id=p.id AND y.stock_id=b.id
         WHERE a.family_only AND a.stock_master_id IS NULL AND a.asset_class='equity'
           AND NOT b.family_only AND b.stock_master_id IS NULL AND b.asset_class='equity'
           AND x.alias_master_id IS NULL AND y.alias_master_id IS NULL
           AND LOWER(x.original_name)=LOWER(COALESCE(y.display_name,y.original_name))
           AND EXISTS (SELECT 1 FROM portfolio_holdings h
               WHERE h.portfolio_id=p.id AND h.stock_id=b.id
                 AND (ABS(h.market_value)>? OR ABS(COALESCE(h.quantity,0))>?))
           AND NOT EXISTS (SELECT 1 FROM portfolio_family_stock_links f
               WHERE f.portfolio_id=a.portfolio_id AND f.stock_id=a.id)",
        [HOLDING_EPSILON.into(), HOLDING_EPSILON.into()])).await?;
    let mut pairs = Vec::new();
    let mut classifications = HashMap::new();
    let mut originals = HashMap::new();
    for row in rows {
        let portfolio: i64 = row.try_get("", "portfolio_id")?;
        let stock: i64 = row.try_get("", "stock_id")?;
        let Ok(member) = crate::family::member_id(row.try_get("", "member")?, row.try_get("", "original")?) else {
            continue;
        };
        *classifications.entry((portfolio, stock)).or_insert(0) += 1;
        *originals.entry((portfolio, member)).or_insert(0) += 1;
        pairs.push((portfolio, stock, member));
    }
    for (portfolio, stock, member) in pairs {
        if classifications[&(portfolio, stock)] == 1 && originals[&(portfolio, member)] == 1 {
            txn.execute_raw(sql(txn,
                "INSERT INTO portfolio_family_stock_links(portfolio_id,stock_id,member_stock_id) VALUES(?,?,?)",
                [portfolio.into(), stock.into(), member.into()])).await?;
        }
    }
    Ok(())
}

async fn backfill_alias_events(txn: &impl ConnectionTrait) -> Result<()> {
    txn.execute_raw(crate::stock_catalog::sql(txn,
        "INSERT INTO stock_alias_events(broker,alias_name,stock_master_id,symbol,action,source,changed_at)
         SELECT a.broker,a.alias_name,m.id,m.symbol,'share','migration',? FROM stock_aliases a
         JOIN stock_master m ON m.id=a.stock_master_id
         WHERE NOT EXISTS (SELECT 1 FROM stock_alias_events e WHERE e.broker=a.broker
            AND e.alias_name=a.alias_name AND e.stock_master_id=a.stock_master_id)",
        [crate::ops::now().into()])).await?;
    Ok(())
}

// 실제 계좌와 잔고가 확인되는 경우에만 이관한다. 예전 원장의 이름·티커가 파일에
// 그대로 있었는지는 알 수 없으므로 명시적인 수동 연결과 해제만 확정한다.
async fn backfill_stock_mappings(txn: &impl ConnectionTrait) -> Result<()> {
    txn.execute_unprepared(
        "INSERT INTO portfolio_stock_mappings
            (portfolio_id,account_id,stock_id,currency,raw_name,raw_symbol,market,
             source,status,evidence,confirmed_at,last_seen_at)
         SELECT h.portfolio_id,h.account_id,h.stock_id,h.currency,
                COALESCE(o.original_name,m.name),COALESCE(o.original_symbol,''),m.exchange,
                'legacy',
                CASE WHEN o.alias_master_id IS NOT NULL THEN 'confirmed'
                     WHEN NOT o.auto_match THEN 'blocked' ELSE 'observed' END,
                CASE WHEN o.alias_master_id IS NOT NULL THEN 'manual'
                     WHEN NOT o.auto_match THEN 'unlink' ELSE 'legacy' END,
                CASE WHEN o.alias_master_id IS NOT NULL THEN s.updated_at END,h.seen_at
         FROM (SELECT portfolio_id,account_id,stock_id,currency,MAX(updated_at) AS seen_at
               FROM portfolio_holdings WHERE account_id IS NOT NULL
               GROUP BY portfolio_id,account_id,stock_id,currency) h
         JOIN portfolio_stocks s ON s.portfolio_id=h.portfolio_id AND s.id=h.stock_id
         LEFT JOIN portfolio_stock_sources o ON o.portfolio_id=s.portfolio_id AND o.stock_id=s.id
         LEFT JOIN stock_master m ON m.id=s.stock_master_id
         WHERE s.asset_class='equity' AND NOT s.family_only AND COALESCE(o.original_name,m.name) IS NOT NULL",
    ).await?;
    Ok(())
}

async fn migrate_stock_sector_allocations(txn: &impl ConnectionTrait) -> Result<()> {
    txn.execute_unprepared(
        "INSERT INTO portfolio_stock_sector_allocations (portfolio_id, stock_id, sector_id, weight)
         SELECT portfolio_id, id, sector_id, 100 FROM portfolio_stocks
         WHERE asset_class = 'equity' AND sector_id IS NOT NULL",
    )
    .await?;
    // 기존 테이블의 외래 키를 다시 만들 필요 없이 이전 컬럼을 비운다.
    txn.execute_unprepared("UPDATE portfolio_stocks SET sector_id = NULL WHERE sector_id IS NOT NULL").await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model,
        ops::{self, StockInput},
        portfolio_db::PortfolioDb,
    };

    async fn legacy_sqlite(path: &Path, rows: &str) {
        let db = sqlite_pool(path, true).await.unwrap();
        for sql in LEGACY_SQLITE_MIGRATIONS {
            db.execute_unprepared(sql).await.unwrap();
        }
        db.execute_unprepared("PRAGMA user_version = 8")
            .await
            .unwrap();
        db.execute_unprepared(rows).await.unwrap();
        db.close().await.unwrap();
    }

    async fn v17_database(path: &Path) -> Result<DatabaseConnection> {
        legacy_sqlite(path, "SELECT 1").await;
        let db = sqlite_pool(path, true).await?;
        for sql in [
            include_str!("../migrations/009_portfolios.sql"),
            include_str!("../migrations/010_integrations.sql"),
            include_str!("../migrations/011_account_sync.sql"),
            include_str!("../migrations/012_stock_sector_allocations.sql"),
            include_str!("../migrations/013_integration_lease.sql"),
            include_str!("../migrations/014_sector_benchmarks.sql"),
            include_str!("../migrations/015_family_classification.sql"),
            include_str!("../migrations/016_mcp_family_read.sql"),
            include_str!("../migrations/017_family_strategies.sql"),
        ] {
            db.execute_unprepared(sql).await?;
        }
        db.execute_unprepared("INSERT INTO portfolios(id) VALUES (0),(1)").await?;
        for id in [0, 1] {
            crate::portfolio_db::initialize(&db, id).await?;
        }
        db.execute_unprepared("PRAGMA user_version = 17").await?;
        Ok(db)
    }

    #[tokio::test]
    async fn s15_sqlite_v19_account_mappings_preserve_decisions_and_split_balances() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v19.db");
        let db = v17_database(&path).await?;
        db.execute_unprepared(include_str!("../migrations/018_stock_parents.sql")).await?;
        let txn = db.begin().await?;
        stock_master::sqlite(&txn).await?;
        txn.commit().await?;
        check_identity_upgrade(db, DatabaseTarget::Sqlite(path)).await
    }

    #[tokio::test]
    #[ignore = "requires STOCK_TEST_MYSQL_URL pointing at a fresh, disposable MySQL database"]
    async fn s15_mysql_v13_identity_upgrade() -> Result<()> {
        let target = DatabaseTarget::try_from(std::env::var("STOCK_TEST_MYSQL_URL")?)?;
        let DatabaseTarget::Mysql(url) = &target else { anyhow::bail!("빈 MySQL 테스트 DB가 필요합니다") };
        let db = mysql_pool(url).await?;
        let existing = db.query_one_raw(Statement::from_string(DbBackend::MySql,
            "SELECT 1 FROM information_schema.tables WHERE table_schema=DATABASE() LIMIT 1")).await?;
        ensure!(existing.is_none(), "기존 테이블이 있는 DB에서는 이관 테스트를 실행할 수 없습니다");
        assert_eq!(migrate_mysql_through_stock_master(&db, &target).await?, 13);
        assert_eq!(mysql_version(&db).await?, 13);
        db.execute_unprepared("INSERT INTO portfolios(id) VALUES (1)").await?;
        crate::portfolio_db::initialize(&db, 1).await?;
        check_identity_upgrade(db, target).await
    }

    async fn check_identity_upgrade(db: DatabaseConnection, target: DatabaseTarget) -> Result<()> {
        use crate::entity::stock_mapping;
        use sea_orm::{EntityTrait, QueryOrder};
        db.execute_unprepared(
            "INSERT INTO users(id,google_sub,email,parent_id) VALUES
               (11,'viewer','viewer@example.com',NULL),(12,'relative','relative@example.com',11);
             UPDATE portfolios SET user_id=11 WHERE id=0;
             UPDATE portfolios SET user_id=12 WHERE id=1;
             INSERT INTO portfolio_stocks(portfolio_id,id,asset_class,family_only,target_weight)
               VALUES (0,7,'equity',TRUE,17),(0,8,'equity',TRUE,23),
                      (1,7,'equity',FALSE,NULL),(1,8,'equity',FALSE,NULL),(1,9,'equity',FALSE,NULL);
             INSERT INTO portfolio_stock_sources(portfolio_id,stock_id,original_name) VALUES
               (0,7,'가족 단일'),(0,8,'가족 동명'),(1,7,'가족 단일'),(1,8,'가족 동명'),(1,9,'가족 동명');
             INSERT INTO portfolio_holdings(portfolio_id,id,stock_id,currency,market_value) VALUES
               (1,1,7,'KRW',100),(1,2,8,'KRW',20),(1,3,9,'KRW',50)"
        ).await?;
        db.execute_unprepared(
            "INSERT INTO portfolio_accounts(portfolio_id,id,company,account_number,account_type)
              VALUES (0,1,'KB증권','011','general'),(0,2,'KB증권','022','general'),(1,3,'타사','033','isa');
             INSERT INTO stock_master(id,name,symbol) VALUES (10,'대표','COHR');
             INSERT INTO stock_aliases(broker,alias_name,stock_master_id) VALUES ('KB증권','옛 표기',10);
             INSERT INTO portfolio_stocks(portfolio_id,id,stock_master_id,asset_class,target_weight,note)
              VALUES (0,1,10,'equity',12,'대표 메모'),(0,2,NULL,'equity',8,'원본 메모'),
                     (0,3,NULL,'equity',NULL,NULL),(0,4,NULL,'cash',NULL,NULL);
             INSERT INTO portfolio_stock_sources(portfolio_id,stock_id,original_name,alias_master_id,auto_match)
              VALUES (0,2,'옛 표기',10,1),(0,3,'해제한 표기',NULL,0),(0,4,'예수금',NULL,1);
             INSERT INTO portfolio_sectors(portfolio_id,id,name) VALUES (0,1,'광통신');
             INSERT INTO portfolio_stock_sector_allocations VALUES (0,1,1,100),(0,2,1,35);
             INSERT INTO portfolio_holdings(portfolio_id,id,stock_id,account_id,currency,quantity,market_value)
              VALUES (0,1,2,1,'KRW',2,200),(0,2,2,1,'KRW',3,300),(0,3,3,2,'KRW',1,50),
                     (0,4,1,2,'KRW',1,40),(0,5,4,1,'KRW',1,60),(0,6,1,NULL,'KRW',1,10)",
        ).await?;
        db.close().await?;
        for _ in 0..2 {
            let db = PortfolioDb::default_portfolio(target.connect().await?);
            match target {
                DatabaseTarget::Mysql(_) => assert_eq!(mysql_version(&db.conn).await?, 18),
                DatabaseTarget::Sqlite(_) => assert_eq!(sqlite_version(&db.conn).await?, SQLITE_VERSION),
            }
            for query in [
                "SELECT 1 FROM stock_listings WHERE source='migration' AND valid_from IS NULL AND active_master_id=10",
                "SELECT 1 FROM stock_alias_events WHERE source='migration' AND action='share' AND stock_master_id=10",
                "SELECT 1 FROM portfolio_family_stock_links WHERE portfolio_id=0",
            ] {
                let result = db.conn.query_all_raw(Statement::from_string(db.conn.get_database_backend(), query)).await?;
                assert_eq!(result.len(), 1, "{query}");
            }
            let (family, count) = crate::family::snapshot(&db).await?;
            assert_eq!(count, 2);
            assert_eq!(family.stock(7).unwrap().target_weight, Some(17.));
            assert!(family.stock(8).is_none());
            assert_eq!(family.stocks.iter().filter(|s| s.name=="가족 동명" && s.id<0).count(), 2);
            let records = stock_mapping::Entity::find().order_by_asc(stock_mapping::Column::StockId)
                .all(&db.conn).await?;
            assert_eq!(records.len(), 3);
            assert_eq!((records[0].raw_name.as_str(), records[0].status.as_str()), ("대표", "observed"));
            assert_eq!((records[1].account_id, records[1].status.as_str()), (1, "confirmed"));
            assert_eq!(records[2].status, "blocked");
            let stock = model::load_stock(&db, 2).await?.unwrap();
            assert_eq!((stock.parent_id, stock.target_weight, stock.note.as_deref()), (Some(1), Some(8.), Some("원본 메모")));
            assert_eq!(stock.sector_weights[&1], 35.);
            let snapshot = model::load_snapshot(&db).await?;
            assert_eq!(snapshot.holdings.len(), 6);
            assert_eq!(snapshot.holdings.iter().map(|h| h.market_value).sum::<f64>(), 660.);
            assert_eq!(snapshot.stock(1).unwrap().target_weight, Some(12.));
            assert!(db.conn.execute_unprepared("UPDATE portfolio_stock_mappings SET account_id=3 WHERE portfolio_id=0").await.is_err());
            db.conn.close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn stock_parents_preserve_v17_ledger_and_restrict_cross_portfolio_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v17.db");
        let db = v17_database(&path).await?;
        db.execute_unprepared(
            "INSERT INTO portfolio_accounts(portfolio_id,id,company,account_number,account_type)
             VALUES (0,8,'KB증권','0123','general');
             INSERT INTO portfolio_sectors(portfolio_id,id,name) VALUES (0,2,'광통신');
             INSERT INTO portfolio_stocks(portfolio_id,id,name,symbol,asset_class,family_only,note) VALUES
               (0,3,'코히어런트',NULL,'equity',FALSE,'유지'),
               (0,4,'코히런트','COHR','equity',FALSE,NULL),
               (0,5,'가족 분류','MRVL','equity',TRUE,NULL),
               (1,6,'다른 원장','COHR','equity',FALSE,NULL);
             INSERT INTO portfolio_stock_sector_allocations VALUES (0,4,2,100);
             INSERT INTO stock_quotes VALUES (0,4,'KRW',123,'test','2026-12-01');
             INSERT INTO portfolio_holdings(portfolio_id,id,stock_id,account_id,currency,quantity,market_value)
               VALUES (0,7,3,8,'KRW',2,246)",
        ).await?;
        db.close().await?;
        let db = connect(&path).await?;
        assert_eq!(sqlite_version(&db.conn).await?, SQLITE_VERSION);
        let stock = model::load_stock(&db, 3).await?.unwrap();
        assert_eq!(stock.note.as_deref(), Some("유지"));
        assert_eq!((stock.parent_id, stock.display_name), (None, None));
        assert!(model::load_stock(&db, 5).await?.unwrap().family_only);
        assert_eq!(model::load_stock(&db, 4).await?.unwrap().sector_weights[&2], 100.0);
        let quote = db.conn.query_one_raw(db.statement("SELECT price FROM stock_quotes WHERE portfolio_id=? AND stock_id=4"))
            .await?.unwrap().try_get_by_index::<f64>(0)?;
        assert_eq!(quote, 123.0);
        let txn = db.begin_write().await?;
        for id in [3, 6] {
            assert!(crate::stock_catalog::link(&txn, 3, Some(id)).await.is_err());
        }
        crate::stock_catalog::link(&txn, 3, Some(4)).await?;
        txn.commit().await?;
        assert!(db.conn.execute_unprepared("DELETE FROM portfolio_stocks WHERE portfolio_id=0 AND id=4").await.is_err());
        let holding = model::load_holding(&db, 7).await?.unwrap();
        assert_eq!((holding.stock_id, holding.account_id, holding.market_value), (3, Some(8), 246.0));
        assert_eq!(model::load_snapshot(&db).await?.holdings[0].stock_id, 4);
        assert!(db.conn.query_all_raw(Statement::from_string(DbBackend::Sqlite, "PRAGMA foreign_key_check")).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn stock_master_upgrade_preserves_aliases_local_ids_and_strategies() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v18.db");
        let db = v17_database(&path).await?;
        db.execute_unprepared(include_str!("../migrations/018_stock_parents.sql")).await?;
        db.execute_unprepared(
            "INSERT INTO portfolio_sectors(portfolio_id,id,name) VALUES (0,1,'광통신'),(1,1,'기술');
             INSERT INTO portfolio_stocks(portfolio_id,id,name,symbol,asset_class,display_name,target_weight,note) VALUES
               (0,1,'코히어런트',NULL,'equity',NULL,4,'원본'),
               (0,2,'Coherent','COHR.K','equity','코히런트',5,'대표'),
               (1,2,'다른 원본명','COHR','equity',NULL,9,'개인'),
               (1,3,'원화 예수금',NULL,'cash',NULL,NULL,NULL),
               (1,4,'미확인',NULL,'equity',NULL,NULL,NULL),
               (1,5,'국내 A','005930.KS','equity',NULL,3,NULL),
               (1,6,'국내 B','005930','equity',NULL,7,NULL);
             UPDATE portfolio_stocks SET parent_id=2 WHERE portfolio_id=0 AND id=1;
             INSERT INTO portfolio_stock_sector_allocations VALUES (0,1,1,50),(0,2,1,100),(1,2,1,25);
             INSERT INTO portfolio_holdings(portfolio_id,id,stock_id,currency,quantity,market_value,api_provider)
               VALUES (0,7,1,'KRW',2,246,'kb'),(1,7,2,'KRW',1,123,NULL);
             INSERT INTO stock_quotes VALUES (0,2,'KRW',123,'test','2026-12-01');
             UPDATE portfolios SET stock_seq=6,holding_seq=7;
             PRAGMA user_version=18",
        ).await?;
        db.close().await?;

        for _ in 0..2 {
            let owner = connect(&path).await?;
            let member = PortfolioDb::new(owner.conn.clone(), 1);
            let conn = &owner.conn;
            let count = |query| Statement::from_string(DbBackend::Sqlite, query);
            for query in [
                "SELECT COUNT(*) FROM pragma_table_info('portfolio_stocks')
                    WHERE name IN ('name','symbol','sector_id','parent_id','display_name','name_without_symbol')",
                "SELECT COUNT(*) FROM pragma_foreign_key_check",
            ] {
                assert_eq!(conn.query_one_raw(count(query)).await?.unwrap().try_get_by_index::<i64>(0)?, 0);
            }
            let check = "SELECT COUNT(DISTINCT stock_master_id) FROM portfolio_stocks WHERE id=2";
            assert_eq!(conn.query_one_raw(count(check)).await?.unwrap().try_get_by_index::<i64>(0)?, 1);
            let check = "SELECT COUNT(*) FROM stock_aliases a JOIN stock_master m ON m.id=a.stock_master_id
                         WHERE a.alias_name='코히어런트' AND m.symbol='COHR'";
            assert_eq!(conn.query_one_raw(count(check)).await?.unwrap().try_get_by_index::<i64>(0)?, 1);
            let original = model::load_stock(&owner, 1).await?.unwrap();
            assert_eq!((original.parent_id, original.sector_weights[&1], original.note.as_deref()), (Some(2), 50., Some("원본")));
            let view = model::load_snapshot(&owner).await?;
            let stock = view.stock(2).unwrap();
            assert_eq!((stock.name.as_str(), stock.symbol.as_deref(), stock.target_weight), ("코히런트", Some("COHR.K"), Some(5.)));
            assert_eq!((view.holdings[0].stock_id, view.holdings[0].market_value), (2,246.));
            let other = model::load_snapshot(&member).await?;
            let stock = other.stock(2).unwrap();
            assert_eq!((stock.note.as_deref(),stock.sector_weights[&1],stock.target_weight), (Some("개인"),25.,Some(9.)));
            assert_eq!(other.stock(3).unwrap().name, "원화 예수금");
            assert!(other.stock(4).unwrap().symbol.is_none());
            assert_eq!(other.stock(5).unwrap().symbol.as_deref(), Some("005930.KS"));
            assert_eq!(other.stock(6).unwrap().symbol.as_deref(), Some("005930"));
            owner.conn.close().await?;
        }
        // 기존 중복 표기의 한쪽을 편집해도 다른 종목의 전략과 식별자는 그대로 둔다.
        let owner = connect(&path).await?;
        let member = PortfolioDb::new(owner.conn.clone(), 1);
        ops::upsert_stocks(&member, vec![StockInput {
            id: Some(5), name: Some("수정한 국내 A".into()), ..Default::default()
        }]).await?;
        let other = model::load_snapshot(&member).await?;
        let edited = other.stock(5).unwrap();
        assert_eq!((edited.name.as_str(), edited.symbol.as_deref(), edited.target_weight),
            ("수정한 국내 A", Some("005930.KS"), Some(3.)));
        assert_eq!(other.stock(6).unwrap().target_weight, Some(7.));

        // 시세에서 확인한 이름은 별칭으로만 등록하고 표준명·원본·개인 표시명·접미사를 보존한다.
        let txn = owner.begin_write().await?;
        crate::stock_catalog::confirm_listing(&txn.conn, "COHR", "코히런트 공식명", Some("NYSE")).await?;
        assert!(matches!(crate::stock_catalog::lookup(&txn, "", "코히런트 공식명", None).await?,
            crate::stock_catalog::Match::Unique(symbol) if symbol == "COHR"));
        txn.commit().await?;
        let raw = model::load_stock(&owner, 2).await?.unwrap();
        assert_eq!(raw.name, "Coherent");
        assert_eq!(raw.display_name.as_deref(), Some("코히런트"));
        assert_eq!(raw.symbol.as_deref(), Some("COHR.K"));
        assert_eq!(model::load_stock(&member, 2).await?.unwrap().name, "다른 원본명");
        Ok(())
    }

    #[tokio::test]
    async fn failed_stock_upgrade_keeps_legacy_data_for_retry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("retry.db");
        let db = v17_database(&path).await?;
        db.execute_unprepared(include_str!("../migrations/018_stock_parents.sql")).await?;
        // 이전 스키마에서 직접 SQL로 만든 티커 없는 대표 행은 자동으로 추정하지 않는다.
        db.execute_unprepared(
            "INSERT INTO portfolio_stocks(portfolio_id,id,name,asset_class,parent_id) VALUES
               (0,1,'대표','equity',NULL), (0,2,'원본','equity',1);
             PRAGMA user_version=18",
        ).await?;
        db.close().await?;
        assert!(connect(&path).await.is_err());
        let db = sqlite_pool(&path, true).await?;
        assert_eq!(sqlite_version(&db).await?, 18);
        db.execute_unprepared("UPDATE portfolio_stocks SET symbol='FIX' WHERE portfolio_id=0 AND id=1").await?;
        db.close().await?;
        let db = connect(&path).await?;
        let original = model::load_stock(&db, 2).await?.unwrap();
        assert_eq!((original.name.as_str(), original.parent_id), ("원본", Some(1)));
        assert_eq!(sqlite_version(&db.conn).await?, SQLITE_VERSION);
        Ok(())
    }

    #[tokio::test]
    async fn sqlite_merges_personal_portfolio_and_retries_missing_source() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("stock.db");
        let target = DatabaseTarget::Sqlite(main.clone());
        let member_key = "0123456789abcdef0123456789abcdef";
        let member = target.member_key_anchor(dir.path(), member_key);
        legacy_sqlite(
            &main,
            &format!(
                "UPDATE settings SET title='Default';
                 INSERT INTO users (id,google_sub,email,legacy) VALUES (1,'owner','owner@example.com',1);
                 INSERT INTO users (id,google_sub,email,portfolio_key,parent_id) VALUES (2,'member','member@example.com','{member_key}',1);
                 INSERT INTO sessions (token_hash,user_id,expires) VALUES ('legacy-session',2,2000000000);
                 INSERT INTO mcp_tokens (user_id,token_hash) VALUES (2,'{}');
                 INSERT INTO mcp_oauth_clients VALUES ('client','[]',TRUE);
                 INSERT INTO mcp_oauth_requests (request_hash,client_id,redirect_uri,challenge,resource,expires,user_id)
                    VALUES ('request','client','redirect','challenge','resource',2000000000,2);
                 INSERT INTO mcp_oauth_tokens (refresh_hash,access_hash,grant_id,client_id,user_id,resource,access_expires,refresh_expires)
                    VALUES ('refresh','access','grant','client',2,'resource',2000000000,2000000000);
                 INSERT INTO stocks (id,name,symbol,asset_class) VALUES (1,'Owner stock','SAME','equity');",
                crate::auth::hash("legacy-token")
            ),
        ).await;

        let error = target.connect().await.unwrap_err();
        assert!(error.to_string().contains("사용자 2"));
        let original = sqlite_pool(&main, false).await.unwrap();
        assert_eq!(sqlite_version(&original).await.unwrap(), 8);
        original.close().await.unwrap();

        legacy_sqlite(
            &member,
            "UPDATE settings SET title='Member';
             INSERT INTO accounts (id,company,account_number,account_type) VALUES (1,'Broker','123','isa');
             INSERT INTO sectors (id,name) VALUES (1,'기존 섹터');
             INSERT INTO stocks (id,name,symbol,asset_class,sector_id) VALUES (1,'Member stock','SAME','equity',1);
             INSERT INTO stocks (id,name,symbol,asset_class) VALUES (7,'Deleted stock','OLD','equity');
             DELETE FROM stocks WHERE id=7;
             INSERT INTO holdings (id,stock_id,account_id,currency,market_value) VALUES (1,1,1,'KRW',123);
             INSERT INTO sector_changes (stock_id,stock_name,to_sector,reason) VALUES (7,'Deleted stock','기존 섹터','History');
             INSERT INTO kb_connection (id,sealed,verified_at) VALUES (1,x'1234','2026-12-09');",
        ).await;

        let db = target.connect().await.unwrap();
        let default = PortfolioDb::default_portfolio(db.clone());
        let personal = PortfolioDb::new(db.clone(), 2);
        // 기존 종목은 미보유여도 관심 종목으로 남기고 이전에 발급된 연결은 개인 전용으로 유지한다.
        assert!(!model::load_stock(&default, 1).await.unwrap().unwrap().family_only);
        assert!(!model::load_stock(&personal, 1).await.unwrap().unwrap().family_only);
        let identity = crate::auth::mcp_user(&db, "legacy-token").await.unwrap().unwrap();
        assert!(!identity.family_read);
        assert_eq!(identity.user.portfolio_id, 2);
        for table in ["mcp_oauth_requests", "mcp_oauth_tokens"] {
            let row = db.query_one_raw(Statement::from_string(DbBackend::Sqlite,
                format!("SELECT family_read FROM {table} WHERE user_id=2")
            )).await.unwrap().unwrap();
            assert!(!row.try_get_by_index::<bool>(0).unwrap());
        }
        let (family, n) = crate::family::snapshot(&default).await.unwrap();
        assert_eq!(n, 2);
        assert_eq!(family.holdings.len(), 1);
        assert_eq!(family.stocks.len(), 1);
        assert!(family.stocks[0].sector_weights.is_empty());
        let personal_family = crate::family::snapshot(&personal).await.unwrap().0;
        assert_eq!(personal_family.stocks[0].sector_weights, [(1, 100.0)].into());
        assert!(model::load_sectors(&personal).await.unwrap()[0].benchmark_etfs.is_empty());
        assert_eq!(
            model::load_settings(&default).await.unwrap().title,
            "Default"
        );
        assert_eq!(
            model::load_settings(&personal).await.unwrap().title,
            "Member"
        );
        assert_eq!(
            model::load_stock(&default, 1).await.unwrap().unwrap().name,
            "Owner stock"
        );
        assert_eq!(
            model::load_stock(&personal, 1).await.unwrap().unwrap().name,
            "Member stock"
        );
        assert_eq!(
            model::load_stock(&personal, 1).await.unwrap().unwrap().sector_weights,
            [(1, 100.0)].into()
        );
        assert!(model::load_holdings(&default).await.unwrap().is_empty());
        assert_eq!(
            model::load_holding(&personal, 1)
                .await
                .unwrap()
                .unwrap()
                .account_id,
            Some(1)
        );
        let changes = model::load_sector_changes(&personal, Some(7), 10).await.unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].to_sector_allocations[0].sector, "기존 섹터");
        assert_eq!(changes[0].to_sector_allocations[0].weight, 100.0);

        let session = db.query_one_raw(Statement::from_string(DbBackend::Sqlite,
            "SELECT p.id FROM sessions s JOIN portfolios p ON p.user_id=s.user_id WHERE s.token_hash='legacy-session'"
        )).await.unwrap().unwrap();
        assert_eq!(session.try_get_by_index::<i64>(0).unwrap(), 2);
        let kb = db
            .query_one_raw(
                personal
                    .statement("SELECT sealed FROM portfolio_kb_connection WHERE portfolio_id=?"),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(kb.try_get_by_index::<Vec<u8>>(0).unwrap(), [0x12, 0x34]);
        assert!(db.execute_unprepared(
            "INSERT INTO portfolio_holdings (portfolio_id,id,stock_id,account_id,currency,market_value) VALUES (0,9,1,1,'KRW',1)"
        ).await.is_err());

        let new_stock = ops::upsert_stocks(
            &personal,
            vec![StockInput {
                name: Some("New stock".into()),
                asset_class: Some("equity".into()),
                ..Default::default()
            }],
        )
        .await
        .unwrap();
        assert_eq!(new_stock.ids, [8]);
        db.close().await.unwrap();

        std::fs::remove_file(member).unwrap();
        let reopened = target.connect().await.unwrap();
        let personal = PortfolioDb::new(reopened, 2);
        assert_eq!(model::load_stocks(&personal).await.unwrap().len(), 2);
    }
}
