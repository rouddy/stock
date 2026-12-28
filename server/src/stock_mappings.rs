//! 계좌에서 관측한 원문과 사용자의 확인을 구분한다. 잔고를 교체해도 관측 내역을 잃지 않는다.
use anyhow::Result;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter,
    Set,
};

use crate::{
    entity::stock_mapping::{ActiveModel, Column, Entity},
    portfolio_db::PortfolioDb,
    stock_catalog::{exchange_hint, sql},
};

type Transaction = PortfolioDb<DatabaseTransaction>;

pub struct Observation<'a> {
    pub account_id: i64,
    pub stock_id: i64,
    pub currency: &'a str,
    pub name: &'a str,
    pub symbol: Option<&'a str>,
    pub api: bool,
    pub status: &'a str,
    pub evidence: &'a str,
}

pub async fn record(db: &Transaction, row: Observation<'_>, now: &str) -> Result<()> {
    let symbol = row.symbol.unwrap_or_default();
    let old = Entity::find()
        .filter(Column::PortfolioId.eq(db.id))
        .filter(Column::AccountId.eq(row.account_id))
        .filter(Column::StockId.eq(row.stock_id))
        .filter(Column::Currency.eq(row.currency))
        .filter(Column::RawName.eq(row.name))
        .filter(Column::RawSymbol.eq(symbol))
        .one(&db.conn)
        .await?;
    let mut item = ActiveModel {
        last_seen_at: Set(now.to_owned()),
        ..Default::default()
    };
    if let Some(existing) = old {
        item.id = Set(existing.id);
        // 코드가 빠진 다음 파일이 수동 확인·해제 결정을 뒤집지 않게 한다.
        if existing.status != "blocked"
            && existing.evidence != "manual"
            && (existing.status != "confirmed" || row.status != "observed")
        {
            item.source = Set(if row.api { "api" } else { "file" }.into());
            item.status = Set(row.status.to_owned());
            item.evidence = Set(row.evidence.to_owned());
            item.confirmed_at = Set((row.status == "confirmed")
                .then(|| existing.confirmed_at.unwrap_or_else(|| now.to_owned())));
        }
        item.update(&db.conn).await?;
    } else {
        ActiveModel {
            portfolio_id: Set(db.id),
            account_id: Set(row.account_id),
            stock_id: Set(row.stock_id),
            currency: Set(row.currency.to_owned()),
            raw_name: Set(row.name.to_owned()),
            raw_symbol: Set(symbol.to_owned()),
            market: Set(exchange_hint(symbol).map(str::to_owned)),
            source: Set(if row.api { "api" } else { "file" }.into()),
            status: Set(row.status.to_owned()),
            evidence: Set(row.evidence.to_owned()),
            confirmed_at: Set((row.status == "confirmed").then(|| now.to_owned())),
            ..item
        }
        .insert(&db.conn)
        .await?;
    }
    Ok(())
}

pub async fn decide(db: &Transaction, stock_id: i64, confirmed: bool) -> Result<()> {
    let (status, evidence) = if confirmed {
        ("confirmed", "manual")
    } else {
        ("blocked", "unlink")
    };
    db.conn
        .execute_raw(sql(
            &db.conn,
            "UPDATE portfolio_stock_mappings SET status=?,evidence=?,confirmed_at=?
         WHERE portfolio_id=? AND stock_id=?",
            [
                status.into(),
                evidence.into(),
                confirmed.then(crate::ops::now).into(),
                db.id.into(),
                stock_id.into(),
            ],
        ))
        .await?;
    Ok(())
}
