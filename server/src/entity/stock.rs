//! 종목 마스터와 티커 없는 증권사 원본. parent_id는 동일 원장의 대표 종목을 가리킨다.
//! 보유 여부와 무관하게 존재하며, exposures/strategy_tags는 JSON 배열 문자열이다.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "portfolio_stocks")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub portfolio_id: i64,
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    /// 가족 잔고에만 적용하고 내 관심종목에는 표시하지 않는 분류
    pub family_only: bool,
    pub name: String,
    pub symbol: Option<String>,
    pub parent_id: Option<i64>,
    pub display_name: Option<String>,
    pub asset_class: String,
    pub target_weight: Option<f64>,
    pub exposures: String,
    pub strategy_tags: String,
    pub note: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
