//! GraphQL API (/api/graphql). 대시보드용 읽기 전용 Query만 제공한다.
//! 데이터 변경은 MCP 도구(/mcp)로만 한다.

use async_graphql::{Context, EmptyMutation, EmptySubscription, Object, Schema};
use sea_orm::DatabaseConnection;

use crate::model::{self, AccountType, SectorChange};
use crate::ops::{self, Strategy};
use crate::summary::{self, AccountView, HoldingFilter, HoldingView, Summary};

pub type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;

pub fn build_schema(db: DatabaseConnection) -> AppSchema {
    Schema::build(Query, EmptyMutation, EmptySubscription).data(db).finish()
}

/// GraphQL 스키마 SDL (`stock-portfolio schema`, docs/graphql.md 갱신용)
pub fn sdl() -> String {
    Schema::build(Query, EmptyMutation, EmptySubscription).finish().sdl()
}

/// anyhow 오류의 원인 체인까지 메시지에 담는다
fn gql_err(e: anyhow::Error) -> async_graphql::Error {
    eprintln!("[graphql] 오류: {e:#}");
    async_graphql::Error::new(format!("{e:#}"))
}

pub struct Query;

#[Object]
impl Query {
    /// 포트폴리오 현황 요약: 총 평가액, 자산군·주 섹터별 현재 vs 목표, 섹터 그룹 점검, 소유자별, 계좌별, 보조 노출, 상위 종목, 경고
    async fn summary(&self, ctx: &Context<'_>) -> async_graphql::Result<Summary> {
        let db = ctx.data::<DatabaseConnection>()?;
        let portfolio = model::load_portfolio(db).await.map_err(gql_err)?;
        Ok(summary::compute(&portfolio))
    }

    /// 보유 종목 (계좌별 한 행, 평가액 내림차순). 모든 필터는 선택이며 대소문자를 구분하지 않는다.
    #[allow(clippy::too_many_arguments)] // GraphQL 인자를 평평하게 유지 (기존 쿼리 호환)
    async fn holdings(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "자산군 code (equity, cash, gold, bond 등)")] asset_class: Option<String>,
        #[graphql(desc = "주 섹터 이름")] sector: Option<String>,
        #[graphql(desc = "소유자")] owner: Option<String>,
        #[graphql(desc = "계좌 id")] account_id: Option<i64>,
        #[graphql(desc = "계좌 종류")] account_type: Option<AccountType>,
        #[graphql(desc = "종목명·티커·메모 부분 일치")] query: Option<String>,
    ) -> async_graphql::Result<Vec<HoldingView>> {
        let db = ctx.data::<DatabaseConnection>()?;
        let portfolio = model::load_portfolio(db).await.map_err(gql_err)?;
        let filter = HoldingFilter {
            asset_class,
            sector,
            owner,
            account_id,
            account_type: account_type.map(|t| t.code().to_string()),
            query,
        };
        Ok(summary::filter_holdings(summary::holding_views(&portfolio), &filter))
    }

    /// 증권 계좌 (평가액 내림차순, 종목이 없는 계좌 포함). 계좌 미지정 금액은 summary.unassignedAccountValue
    async fn accounts(&self, ctx: &Context<'_>) -> async_graphql::Result<Vec<AccountView>> {
        let db = ctx.data::<DatabaseConnection>()?;
        let portfolio = model::load_portfolio(db).await.map_err(gql_err)?;
        Ok(summary::account_views(&portfolio).0)
    }

    /// 목표 설정: 자산군·주 섹터·섹터 그룹 목표, 환율, 한도 규칙, 전략 원칙 메모
    async fn strategy(&self, ctx: &Context<'_>) -> async_graphql::Result<Strategy> {
        let db = ctx.data::<DatabaseConnection>()?;
        ops::strategy(db).await.map_err(gql_err)
    }

    /// 주 섹터 변경 이력 (최신순)
    async fn sector_changes(
        &self,
        ctx: &Context<'_>,
        holding_id: Option<i64>,
        #[graphql(default = 50, validator(minimum = 1, maximum = 500))] limit: i64,
    ) -> async_graphql::Result<Vec<SectorChange>> {
        let db = ctx.data::<DatabaseConnection>()?;
        model::load_sector_changes(db, holding_id, limit as u64).await.map_err(gql_err)
    }
}
