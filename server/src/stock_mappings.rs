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
    pub matched_symbol: Option<&'a str>,
    pub conflict: Option<&'a str>,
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
    if old
        .as_ref()
        .is_none_or(|r| r.status != row.status && r.status != "blocked" && r.evidence != "manual")
    {
        let reason = match row.evidence {
            "broker_code" => "증권사 코드",
            "file_code" => "파일 코드",
            "alias" => "공유 별칭",
            "account" => "계좌 확인",
            "rule" => "종목 규칙",
            "manual" => "직접 확인",
            "name" => "종목명 일치",
            "unlink" => "해제 유지",
            "needs_link" => "대표 연결 필요",
            _ => "원본 보존",
        };
        let detail = format!(
            "계좌 ID {} · {} · {} · {}",
            row.account_id,
            row.currency,
            row.conflict.unwrap_or(reason),
            row.matched_symbol.or(row.symbol).unwrap_or("미확인")
        );
        event(
            db,
            row.stock_id,
            row.name,
            if row.conflict.is_some() {
                "충돌 보류"
            } else {
                "가져오기"
            },
            &detail,
        )
        .await?;
    }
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

pub(crate) async fn event(
    db: &Transaction,
    id: i64,
    name: &str,
    action: &str,
    detail: &str,
) -> Result<()> {
    db.conn.execute_raw(sql(&db.conn,
        "INSERT INTO portfolio_stock_events(portfolio_id,stock_id,name,action,detail,changed_at) VALUES (?,?,?,?,?,?)",
        [db.id.into(),id.into(),name.into(),action.into(),detail.into(),crate::ops::now().into()])).await?;
    Ok(())
}
