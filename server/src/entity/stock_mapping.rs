//! 계좌에서 확인한 원본 표기. 실제 잔고와 별도로 유지한다.
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, serde::Serialize)]
#[sea_orm(table_name = "portfolio_stock_mappings")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub portfolio_id: i64,
    pub account_id: i64,
    pub stock_id: i64,
    pub currency: String,
    pub raw_name: String,
    pub raw_symbol: String,
    pub market: Option<String>,
    pub source: String,
    pub status: String,
    pub evidence: String,
    pub confirmed_at: Option<String>,
    pub last_seen_at: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
