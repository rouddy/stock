//! 보유 종목 (계좌별 한 행). market_value는 보유 통화 기준이며, exposures/strategy_tags는 JSON 배열 문자열이다.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "holdings")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub name: String,
    pub symbol: Option<String>,
    pub owner: String,
    /// accounts.id. NULL = 계좌 미지정
    pub account_id: Option<i64>,
    pub asset_class: String,
    pub sector_id: Option<i64>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub price: Option<f64>,
    pub market_value: f64,
    pub target_weight: Option<f64>,
    pub exposures: String,
    pub strategy_tags: String,
    pub note: Option<String>,
    pub cost_basis: Option<f64>,
    pub purchase_amount: Option<f64>,
    pub unrealized_gain: Option<f64>,
    pub return_rate: Option<f64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
