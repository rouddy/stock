//! Imports the old database-per-user layout into the shared portfolio tables.
use anyhow::{Context, Result, ensure};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement, Value};

use crate::portfolio_db::{DEFAULT_PORTFOLIO_ID, LocalId, initialize, insert_personal, register};

struct Table {
    name: &'static str,
    columns: &'static str,
    sequence: Option<LocalId>,
}

// Copy parents before children. Settings and KB connections now use portfolio_id as their only key.
const TABLES: &[Table] = &[
    Table {
        name: "settings",
        columns: "title,base_currency,valuation_date,strategy_revised_at,single_holding_max_weight,holding_buy_stop_pp,holding_rebalance_pp,rebalance_band_pp,notes,updated_at",
        sequence: None,
    },
    Table {
        name: "fx_rates",
        columns: "currency,rate,updated_at",
        sequence: None,
    },
    Table {
        name: "asset_classes",
        columns: "code,name,target_weight,tolerance_pp,sort_order",
        sequence: None,
    },
    Table {
        name: "sectors",
        columns: "id,name,description,target_weight,max_weight,tolerance_pp,sort_order",
        sequence: Some(LocalId::Sector),
    },
    Table {
        name: "sector_groups",
        columns: "id,name,description,target_weight,max_weight",
        sequence: Some(LocalId::SectorGroup),
    },
    Table {
        name: "sector_group_members",
        columns: "group_id,sector_id",
        sequence: None,
    },
    Table {
        name: "accounts",
        columns: "id,company,account_number,account_type,created_at,updated_at",
        sequence: Some(LocalId::Account),
    },
    Table {
        name: "stocks",
        columns: "id,name,symbol,asset_class,sector_id,target_weight,exposures,strategy_tags,note,created_at,updated_at",
        sequence: Some(LocalId::Stock),
    },
    Table {
        name: "holdings",
        columns: "id,stock_id,owner,account_id,currency,quantity,price,market_value,cost_basis,purchase_amount,unrealized_gain,return_rate,created_at,updated_at",
        sequence: Some(LocalId::Holding),
    },
    Table {
        name: "sector_changes",
        columns: "id,stock_id,stock_name,from_sector,to_sector,reason,changed_at",
        sequence: Some(LocalId::SectorChange),
    },
    Table {
        name: "kb_connection",
        columns: "sealed,verified_at",
        sequence: None,
    },
];

pub async fn migrate(
    txn: &DatabaseTransaction,
    target: &crate::db::DatabaseTarget,
    has_legacy: bool,
) -> Result<()> {
    let backend = txn.get_database_backend();
    let claim = if backend == DbBackend::MySql {
        "INSERT IGNORE INTO portfolios (id) VALUES (0)"
    } else {
        "INSERT INTO portfolios (id) VALUES (0) ON CONFLICT(id) DO NOTHING"
    };
    // The default row is inserted in the same transaction as all copied data.
    if txn.execute_unprepared(claim).await?.rows_affected() == 0 {
        return Ok(());
    }
    if !has_legacy {
        return initialize(txn, DEFAULT_PORTFOLIO_ID).await;
    }

    copy(txn, txn, DEFAULT_PORTFOLIO_ID)
        .await
        .context("기본 원장 이관 실패")?;
    let users = txn
        .query_all_raw(Statement::from_string(
            backend,
            "SELECT id, portfolio_key, legacy FROM users ORDER BY id",
        ))
        .await?;
    for row in users {
        let id: i64 = row.try_get("", "id")?;
        if row.try_get::<bool>("", "legacy")? {
            register(txn, id, true).await?;
            continue;
        }
        let key: String = row.try_get("", "portfolio_key")?;
        let source = target
            .open_legacy_member(&key)
            .await
            .with_context(|| format!("사용자 {id}의 기존 원장을 열 수 없습니다"))?;
        insert_personal(txn, id).await?;
        copy(txn, &source, id)
            .await
            .with_context(|| format!("사용자 {id}의 기존 원장 이관 실패"))?;
        source.close().await?;
    }
    Ok(())
}

async fn copy(
    txn: &DatabaseTransaction,
    source: &impl ConnectionTrait,
    portfolio_id: i64,
) -> Result<()> {
    let backend = source.get_database_backend();
    if backend == DbBackend::MySql {
        // Read the current AUTO_INCREMENT counters, including IDs of deleted rows.
        source
            .execute_unprepared("SET SESSION information_schema_stats_expiry=0")
            .await?;
    }
    for table in TABLES {
        let rows = source
            .query_all_raw(Statement::from_string(
                backend,
                format!("SELECT {} FROM {}", table.columns, table.name),
            ))
            .await
            .with_context(|| format!("{} 읽기 실패", table.name))?;
        if table.name == "settings" {
            ensure!(rows.len() == 1, "기존 원장의 settings 행이 없습니다");
        }
        let columns: Vec<_> = table.columns.split(',').collect();
        let placeholders = vec!["?"; columns.len() + 1].join(",");
        let insert = format!(
            "INSERT INTO portfolio_{} (portfolio_id,{}) VALUES ({placeholders})",
            table.name, table.columns
        );
        let mut highest_id: i64 = 0;
        for row in rows {
            let mut values = vec![portfolio_id.into()];
            for column in &columns {
                let value: Value = match *column {
                    "id" | "group_id" | "sector_id" | "account_id" | "stock_id" | "sort_order" => {
                        let value: Option<i64> = row.try_get("", column)?;
                        if *column == "id" {
                            highest_id = highest_id.max(value.unwrap_or(0));
                        }
                        value.into()
                    }
                    "single_holding_max_weight"
                    | "holding_buy_stop_pp"
                    | "holding_rebalance_pp"
                    | "rebalance_band_pp"
                    | "rate"
                    | "target_weight"
                    | "max_weight"
                    | "tolerance_pp"
                    | "quantity"
                    | "price"
                    | "market_value"
                    | "cost_basis"
                    | "purchase_amount"
                    | "unrealized_gain"
                    | "return_rate" => row.try_get::<Option<f64>>("", column)?.into(),
                    "sealed" => row.try_get::<Option<Vec<u8>>>("", column)?.into(),
                    _ => row.try_get::<Option<String>>("", column)?.into(),
                };
                values.push(value);
            }
            txn.execute_raw(Statement::from_sql_and_values(backend, &insert, values))
                .await?;
        }
        if let Some(kind) = table.sequence {
            let previous = previous_id(source, table.name).await?;
            let query = format!("UPDATE portfolios SET {}=? WHERE id=?", kind.sequence());
            txn.execute_raw(Statement::from_sql_and_values(
                backend,
                query,
                [highest_id.max(previous).into(), portfolio_id.into()],
            ))
            .await?;
        }
    }
    Ok(())
}

async fn previous_id(source: &impl ConnectionTrait, table: &str) -> Result<i64> {
    let backend = source.get_database_backend();
    let query = if backend == DbBackend::Sqlite {
        "SELECT seq FROM sqlite_sequence WHERE name=?"
    } else {
        "SELECT AUTO_INCREMENT FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=?"
    };
    let row = source
        .query_one_raw(Statement::from_sql_and_values(
            backend,
            query,
            [table.into()],
        ))
        .await?;
    let Some(row) = row else {
        return Ok(0);
    };
    if backend == DbBackend::Sqlite {
        Ok(row.try_get_by_index::<i64>(0)?)
    } else {
        Ok(row
            .try_get_by_index::<Option<u64>>(0)?
            .unwrap_or(1)
            .saturating_sub(1)
            .try_into()?)
    }
}
