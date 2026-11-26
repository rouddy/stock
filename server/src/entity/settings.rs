//! 포트폴리오 전역 설정 (id = 1 단일 행)

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i32,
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
