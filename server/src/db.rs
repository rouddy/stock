//! SQLite 연결(SeaORM)과 스키마 마이그레이션.
//!
//! 웹 서버와 stdio MCP 프로세스가 같은 파일을 동시에 열 수 있도록 WAL + busy_timeout을 켠다.
//! 쓰기 트랜잭션이 "읽고 나서 쓰기"를 하므로 프로세스 안에서는 연결을 1개로 두어 직렬화한다
//! (여러 연결이 동시에 쓰기로 승격하면 SQLITE_BUSY가 날 수 있다).

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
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
];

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
    let db = Database::connect(options).await.with_context(|| format!("DB 열기 실패: {}", path.display()))?;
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
        txn.execute_unprepared(sql).await.with_context(|| format!("스키마 마이그레이션 v{version} 실패"))?;
        if version == 1 && personal {
            txn.execute_unprepared("DELETE FROM asset_classes WHERE code='gold'").await?;
        }
        txn.execute_unprepared(&format!("PRAGMA user_version = {version}")).await?;
        txn.commit().await?;
    }
    Ok(())
}
