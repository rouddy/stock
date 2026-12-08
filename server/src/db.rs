//! SQLite/MySQL 연결(SeaORM)과 스키마 마이그레이션.
//!
//! 웹 서버와 stdio MCP 프로세스가 같은 파일을 동시에 열 수 있도록 WAL + busy_timeout을 켠다.
//! 쓰기 트랜잭션이 "읽고 나서 쓰기"를 하므로 프로세스 안에서는 연결을 1개로 두어 직렬화한다
//! (여러 연결이 동시에 쓰기로 승격하면 SQLITE_BUSY가 날 수 있다).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::Url;
use sea_orm::sqlx::sqlite::SqliteJournalMode;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement, TransactionTrait};

/// 스키마 버전은 PRAGMA user_version에 기록한다. 변경 시 SQL 파일을 추가하고 여기에 등록한다.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"),            // user_version 1
    include_str!("../migrations/002_accounts.sql"),        // user_version 2: 계좌 테이블, holdings.account_id
    include_str!("../migrations/003_holding_details.sql"), // user_version 3: 매입단가, 매입금액, 평가손익, 수익률
    include_str!("../migrations/004_stocks.sql"),          // user_version 4: stocks 마스터 테이블과 holdings 원장 분리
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
            // MySQL identifiers are limited to 64 characters; reserve 35 for "_p_" and the key.
            ensure!(
                url.host().is_some()
                    && !name.is_empty()
                    && name.len() <= 29
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    && url.path() == format!("/{name}"),
                "MySQL DB 이름은 영문, 숫자, 밑줄, 하이픈 1~29자로 지정하세요"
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

    pub async fn connect(&self) -> Result<DatabaseConnection> {
        match self {
            Self::Sqlite(path) => connect(path).await,
            Self::Mysql(url) => {
                let db = mysql_pool(url).await?;
                migrate_mysql(&db, false).await?;
                Ok(db)
            }
        }
    }

    pub async fn connect_member(&self, key: &str, local_path: &Path) -> Result<DatabaseConnection> {
        ensure!(
            key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
            "개인 원장 키 형식 오류"
        );
        match self {
            Self::Sqlite(_) => connect_portfolio(local_path, true).await,
            Self::Mysql(url) => {
                let schema = format!("{}_p_{key}", &url.path()[1..]);
                // Use a separate connection: CREATE DATABASE would commit the login transaction.
                let admin = mysql_pool(url).await?;
                admin
                    .execute_unprepared(&format!(
                        "CREATE DATABASE IF NOT EXISTS `{schema}` CHARACTER SET utf8mb4"
                    ))
                    .await?;
                admin.close().await?;
                let mut member_url = url.clone();
                member_url.set_path(&schema);
                let db = mysql_pool(&member_url).await?;
                migrate_mysql(&db, true).await?;
                Ok(db)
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

async fn migrate_mysql(db: &DatabaseConnection, personal: bool) -> Result<()> {
    db.execute_unprepared("CREATE TABLE IF NOT EXISTS schema_migrations (version INT PRIMARY KEY) ENGINE=InnoDB")
        .await?;
    let applied = db
        .query_one_raw(Statement::from_string(
            DbBackend::MySql,
            "SELECT version FROM schema_migrations WHERE version=1",
        ))
        .await?;
    if applied.is_none() {
        db.execute_unprepared(include_str!("../migrations/mysql/001_init.sql"))
            .await?;
        // 초기 데이터와 버전은 같은 트랜잭션으로 기록한다.
        let txn = db.begin().await?;
        if txn
            .execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (1)")
            .await?
            .rows_affected()
            == 1
        {
            txn.execute_unprepared(
                "INSERT INTO settings (id) VALUES (1);
                INSERT INTO fx_rates (currency,rate) VALUES ('KRW',1);
                INSERT INTO asset_classes (code,name,sort_order) VALUES
                ('equity','주식 위험자산',1),('cash','현금',2),('bond','채권',4)",
            )
            .await?;
            if !personal {
                txn.execute_unprepared("INSERT INTO asset_classes (code,name,sort_order) VALUES ('gold','금',3)")
                    .await?;
            }
        }
        txn.commit().await?;
    }
    if !personal
        && db.query_one_raw(Statement::from_string(
            DbBackend::MySql,
            "SELECT version FROM schema_migrations WHERE version=2",
        ))
        .await?
        .is_none()
    {
        db.execute_unprepared(include_str!("../migrations/mysql/002_mcp_oauth.sql"))
            .await?;
        db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (2)")
            .await?;
    }
    Ok(())
}

pub async fn connect(path: &Path) -> Result<DatabaseConnection> {
    connect_portfolio(path, false).await
}

pub async fn connect_portfolio(path: &Path, personal: bool) -> Result<DatabaseConnection> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("DB 디렉터리 생성 실패: {}", dir.display()))?;
    }
    let file = path.to_path_buf();
    let mut options = ConnectOptions::new(format!("sqlite://{}", path.display()));
    options
        .max_connections(1)
        .min_connections(1)
        .sqlx_logging(false)
        .map_sqlx_sqlite_opts(move |o| {
            o.filename(&file)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .foreign_keys(true)
                .busy_timeout(Duration::from_secs(5))
        });
    let db = Database::connect(options)
        .await
        .with_context(|| format!("DB 열기 실패: {}", path.display()))?;
    migrate(&db, personal).await?;
    Ok(db)
}

async fn migrate(db: &DatabaseConnection, personal: bool) -> Result<()> {
    let row = db
        .query_one_raw(Statement::from_string(DbBackend::Sqlite, "PRAGMA user_version"))
        .await?
        .context("PRAGMA user_version 조회 실패")?;
    let current: i64 = row.try_get_by_index(0)?;
    for (idx, sql) in MIGRATIONS.iter().enumerate().skip(current.max(0) as usize) {
        let version = idx + 1;
        let txn = db.begin().await?;
        txn.execute_unprepared(sql)
            .await
            .with_context(|| format!("스키마 마이그레이션 v{version} 실패"))?;
        if version == 1 && personal {
            txn.execute_unprepared("DELETE FROM asset_classes WHERE code='gold'")
                .await?;
        }
        txn.execute_unprepared(&format!("PRAGMA user_version = {version}"))
            .await?;
        txn.commit().await?;
    }
    Ok(())
}
