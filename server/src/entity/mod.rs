//! SeaORM 엔티티 (테이블당 한 파일). 스키마 정의 원본은 migrations/*.sql 이다.
//! 관계(join)는 데이터가 작아 Rust에서 직접 매핑하므로 Relation은 비워 둔다.

pub mod account;
pub mod asset_class;
pub mod fx_rate;
pub mod holding;
pub mod sector;
pub mod sector_change;
pub mod sector_group;
pub mod sector_group_member;
pub mod settings;
pub mod stock;
pub mod stock_mapping;
pub mod stock_sector_allocation;
