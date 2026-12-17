//! 주 섹터 변경 이력 (종목 삭제 후에도 보존)

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "portfolio_sector_changes")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub portfolio_id: i64,
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    pub stock_id: i64,
    pub stock_name: String,
    pub from_sector: Option<String>,
    pub to_sector: Option<String>,
    pub allocation_details: Option<String>,
    pub reason: String,
    pub changed_at: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
