//! 원장별 설정 (portfolio_id당 한 행)

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "portfolio_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub portfolio_id: i64,
    pub title: String,
    pub base_currency: String,
    pub valuation_date: Option<String>,
    pub strategy_revised_at: Option<String>,
    pub single_holding_max_weight: f64,
    pub holding_buy_stop_pp: f64,
    pub holding_rebalance_pp: f64,
    pub rebalance_band_pp: f64,
    pub notes: String,
    pub updated_at: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
