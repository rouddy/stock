//! 주 섹터 변경 이력 (종목 삭제 후에도 보존)

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "sector_changes")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub holding_id: i64,
    pub holding_name: String,
    pub from_sector: Option<String>,
    pub to_sector: Option<String>,
    pub reason: String,
    pub changed_at: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
