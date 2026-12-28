//! 원장별 종목 ID, 잔고, 시세, 분류와 이력을 유지한 채 종목 식별 정보를 이관한다.
use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, FromQueryResult, Statement, TransactionTrait,
};

use crate::{
    research::canonical_symbol,
    stock_catalog::{self, sql},
};

#[derive(FromQueryResult)]
struct Previous {
    portfolio_id: i64,
    id: i64,
    name: String,
    symbol: Option<String>,
    parent_id: Option<i64>,
    display_name: Option<String>,
    asset_class: String,
    family_only: bool,
}

impl Previous {
    fn code(&self) -> Option<&str> {
        self.symbol.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

async fn backfill(txn: &DatabaseTransaction) -> Result<()> {
    let backend = txn.get_database_backend();
    let table = if backend == DbBackend::Sqlite {
        "legacy_stock_identities"
    } else {
        "portfolio_stocks"
    };
    let select = format!(
        "SELECT portfolio_id,id,name,symbol,parent_id,display_name,asset_class,family_only
        FROM {table} ORDER BY family_only,portfolio_id,id"
    );
    let rows = Previous::find_by_statement(Statement::from_string(backend, select))
        .all(txn)
        .await?;

    // 같은 원장에 005930과 005930.KS가 모두 등록돼 있으면 두 종목의 설정을 각각 보존한다.
    let mut seen = HashSet::new();
    let mut ambiguous = HashSet::new();
    for row in &rows {
        if let Some(code) = row.code() {
            let key = canonical_symbol(code);
            if !seen.insert((row.portfolio_id, key.clone())) {
                ambiguous.insert((row.portfolio_id, key));
            }
        }
    }
    let mut masters = HashMap::new();
    for row in &rows {
        let Some(code) = row.code() else { continue };
        let mut symbol = canonical_symbol(code);
        if ambiguous.contains(&(row.portfolio_id, symbol.clone())) {
            symbol = code.to_ascii_uppercase();
        }
        let master = stock_catalog::raw_master(txn, &row.name, &symbol, stock_catalog::exchange_hint(code)).await?;
        txn.execute_raw(sql(
            txn,
            "UPDATE portfolio_stocks SET stock_master_id=? WHERE portfolio_id=? AND id=?",
            [master.id.into(), row.portfolio_id.into(), row.id.into()],
        ))
        .await?;
        masters.insert((row.portfolio_id, row.id), master.id);
        let name = (master.name != row.name).then_some(row.name.as_str());
        let original = row.symbol.as_deref().filter(|value| *value != master.symbol);
        if name.is_some() || original.is_some() || row.display_name.is_some() {
            stock_catalog::save_source(
                txn,
                row.portfolio_id,
                row.id,
                name,
                original,
                row.display_name.as_deref(),
                None,
            )
            .await?;
        }
        if row.asset_class == "equity" && !row.family_only {
            stock_catalog::share_source(txn, row.portfolio_id, row.id, &row.name, master.id).await?;
        }
    }

    // 대표 종목이 원본보다 나중에 만들어진 경우도 있으므로 참조는 마지막에 복원한다.
    for row in rows.iter().filter(|row| row.code().is_none()) {
        let linked = match row.parent_id {
            Some(parent) => {
                let master = *masters
                    .get(&(row.portfolio_id, parent))
                    .context("기존 대표 종목의 티커가 없습니다")?;
                stock_catalog::share_source(txn, row.portfolio_id, row.id, &row.name, master).await?;
                Some(master)
            }
            None => None,
        };
        stock_catalog::save_source(
            txn,
            row.portfolio_id,
            row.id,
            Some(&row.name),
            row.symbol.as_deref(),
            row.display_name.as_deref(),
            linked,
        )
        .await?;
    }
    // 기존 열을 제거하기 전에 실제 조회 경로로 모든 원장의 종목과 연결을 대조한다.
    let portfolios: HashSet<_> = rows.iter().map(|row| row.portfolio_id).collect();
    let mut previous: HashMap<_, _> = rows.into_iter().map(|row| ((row.portfolio_id, row.id), row)).collect();
    for portfolio in portfolios {
        for stock in stock_catalog::identities(txn, portfolio).await? {
            let old = previous
                .remove(&(portfolio, stock.id))
                .context("이관 중 중복되거나 추가된 종목이 있습니다")?;
            let symbol = old.symbol.as_deref().filter(|s| !s.trim().is_empty());
            ensure!(
                stock.name == old.name
                    && stock.symbol.as_deref() == symbol
                    && stock.display_name == old.display_name
                    && stock.parent_id == old.parent_id
                    && stock.asset_class == old.asset_class,
                "종목 이관 검증 실패 (원장 {portfolio}, 종목 {})",
                old.id
            );
        }
    }
    ensure!(
        previous.is_empty(),
        "이관 후 누락된 종목이 {}개 있습니다",
        previous.len()
    );
    Ok(())
}

pub async fn sqlite(txn: &DatabaseTransaction) -> Result<()> {
    txn.execute_unprepared(include_str!("../../migrations/019_stock_master.sql"))
        .await?;
    backfill(txn).await?;
    txn.execute_unprepared("DROP TABLE legacy_stock_identities").await?;
    ensure!(
        txn.query_all_raw(sql(txn, "PRAGMA foreign_key_check", []))
            .await?
            .is_empty(),
        "종목 이관 후 외래 키 검증 실패"
    );
    txn.execute_unprepared("PRAGMA user_version = 19").await?;
    Ok(())
}

async fn mysql_column(db: &DatabaseConnection, name: &str) -> Result<bool> {
    Ok(db
        .query_one_raw(sql(
            db,
            "SELECT 1 FROM information_schema.COLUMNS
        WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='portfolio_stocks' AND COLUMN_NAME=?",
            [name.into()],
        ))
        .await?
        .is_some())
}

// MySQL은 제약 이름을 DB 생성 시점에 부여한다. 제거 대상 컬럼을 참조하는 제약만 찾는다.
async fn remove_legacy_columns(db: &DatabaseConnection) -> Result<()> {
    let keys = db
        .query_all_raw(sql(
            db,
            "SELECT CONSTRAINT_NAME
        FROM information_schema.KEY_COLUMN_USAGE
        WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='portfolio_stocks'
          AND COLUMN_NAME IN ('parent_id','sector_id') AND REFERENCED_TABLE_NAME IS NOT NULL",
            [],
        ))
        .await?;
    let checks = db
        .query_all_raw(sql(
            db,
            "SELECT c.CONSTRAINT_NAME
        FROM information_schema.TABLE_CONSTRAINTS t JOIN information_schema.CHECK_CONSTRAINTS c
          ON c.CONSTRAINT_SCHEMA=t.CONSTRAINT_SCHEMA AND c.CONSTRAINT_NAME=t.CONSTRAINT_NAME
        WHERE t.TABLE_SCHEMA=DATABASE() AND t.TABLE_NAME='portfolio_stocks' AND t.CONSTRAINT_TYPE='CHECK'
          AND (c.CHECK_CLAUSE LIKE '%parent_id%' OR c.CHECK_CLAUSE LIKE '%display_name%')",
            [],
        ))
        .await?;
    let indexes = db
        .query_all_raw(sql(
            db,
            "SELECT DISTINCT INDEX_NAME
        FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='portfolio_stocks'
          AND COLUMN_NAME IN ('parent_id','sector_id','name_without_symbol','symbol')",
            [],
        ))
        .await?;
    let mut changes = Vec::new();
    for (kind, names) in [("FOREIGN KEY", keys), ("CHECK", checks), ("INDEX", indexes)] {
        for row in names {
            let name: String = row.try_get_by_index(0)?;
            changes.push(format!("DROP {kind} `{}`", name.replace('`', "``")));
        }
    }
    for column in [
        "name_without_symbol",
        "display_name",
        "parent_id",
        "sector_id",
        "symbol",
        "name",
    ] {
        changes.push(format!("DROP COLUMN {column}"));
    }
    db.execute_unprepared(&format!("ALTER TABLE portfolio_stocks {}", changes.join(", ")))
        .await?;
    Ok(())
}

async fn mysql_locked(db: &DatabaseConnection) -> Result<()> {
    if super::mysql_version(db).await? >= 13 {
        return Ok(());
    }
    // DDL은 별도로 커밋된다. 컬럼 추가, 데이터 복사, 기존 컬럼 제거 각각의 직후에 재시작할 수 있다.
    for ddl in include_str!("../../migrations/mysql/013_stock_master.sql")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if ddl.starts_with("ALTER TABLE") && mysql_column(db, "stock_master_id").await? {
            continue;
        }
        db.execute_unprepared(ddl).await?;
    }
    if mysql_column(db, "name").await? {
        let txn = db.begin().await?;
        backfill(&txn).await?;
        txn.commit().await?;
        remove_legacy_columns(db).await?;
    }
    db.execute_unprepared("INSERT IGNORE INTO schema_migrations VALUES (13)")
        .await?;
    Ok(())
}

pub async fn mysql(db: &DatabaseConnection) -> Result<()> {
    // mysql_pool의 단일 연결에서 동시에 시작한 서버와 CLI의 스키마 변경을 직렬화한다.
    let lock = "SELECT GET_LOCK(CONCAT('stock13:',LEFT(DATABASE(),56)),30)";
    let acquired = db
        .query_one_raw(sql(db, lock, []))
        .await?
        .context("이관 잠금 조회 실패")?;
    ensure!(
        acquired.try_get_by_index::<i64>(0)? == 1,
        "다른 종목 이관이 진행 중입니다"
    );
    let result = mysql_locked(db).await;
    db.query_one_raw(sql(
        db,
        "SELECT RELEASE_LOCK(CONCAT('stock13:',LEFT(DATABASE(),56)))",
        [],
    ))
    .await?;
    result
}
