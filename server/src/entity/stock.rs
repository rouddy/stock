//! 원장별 종목 설정. 계좌별 잔고와 배분은 원장 안의 ID를 참조한다.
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
    pub stock_master_id: Option<i64>,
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
