//! 보유 잔고 원장 (계좌별 한 행). market_value는 보유 통화 기준이며,
//! 종목의 분류·목표·태그·메모는 stocks(stock_id)에 보관한다.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "portfolio_holdings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub portfolio_id: i64,
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    /// stocks.id (ON DELETE RESTRICT)
    pub stock_id: i64,
    /// 이 잔고를 마지막으로 가져온 증권사 API. 파일과 수동 입력은 NULL.
    pub api_provider: Option<String>,
    pub owner: String,
    /// accounts.id. NULL = 계좌 미지정
    pub account_id: Option<i64>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub price: Option<f64>,
    pub market_value: f64,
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
