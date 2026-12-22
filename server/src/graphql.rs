//! GraphQL API (/api/graphql). 대시보드용 읽기 전용 Query만 제공한다.
//! 데이터 변경은 REST API(/api/*)와 MCP 도구(/mcp)로 한다.

use async_graphql::{Context, EmptyMutation, EmptySubscription, Object, Schema};
use crate::portfolio_db::PortfolioDb;

use crate::model::{self, AccountType, SectorChange};
use crate::ops::{self, Strategy};
use crate::summary::{self, AccountView, HoldingFilter, HoldingView, StockFilter, StockView, Summary};

pub type AppSchema = Schema<Query, EmptyMutation, EmptySubscription>;

pub fn build_schema() -> AppSchema {
    Schema::build(Query, EmptyMutation, EmptySubscription).finish()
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
    /// 등록한 벤치마크의 공시 비중 상위 10개와 해당 섹터의 실제 보유 비중을 비교한다.
    async fn sector_etf(
        &self,
        ctx: &Context<'_>,
        sector_id: i64,
        symbol: String,
    ) -> async_graphql::Result<crate::research::comparison::SectorEtf> {
        let p = ctx.data::<model::Portfolio>()?;
        crate::research::comparison::top_holdings(p, sector_id, &symbol).await.map_err(gql_err)
    }

    /// 해당 섹터의 보유 기업 중 원화 시가총액을 확인한 종목끼리 비중을 비교한다.
    async fn sector_market_caps(
        &self,
        ctx: &Context<'_>,
        sector_id: i64,
    ) -> async_graphql::Result<crate::research::market_caps::SectorMarketCaps> {
        let p = ctx.data::<model::Portfolio>()?;
        crate::research::market_caps::analyze(p, sector_id).await.map_err(gql_err)
    }

    /// 국내·미국 상장 ETF를 티커·상품명·투자 목적으로 검색한다 (최대 30개).
    async fn etf_benchmarks(&self, query: String) -> async_graphql::Result<crate::research::catalog::EtfSearch> {
        crate::research::catalog::search(&query).await.map_err(gql_err)
    }

    /// 설정과 비교 탭에 표시할 ETF 상품명을 종목코드 목록으로 한 번에 조회한다.
    async fn etf_listings(&self, symbols: Vec<String>) -> Vec<crate::research::catalog::ListedEtf> {
        crate::research::catalog::listings(symbols).await
    }

    /// 포트폴리오 현황 요약: 총 평가액, 자산군·섹터별 현재 vs 목표, 섹터 그룹 점검, 소유자별, 계좌별, 보조 노출, 상위 종목, 경고
    async fn summary(&self, ctx: &Context<'_>) -> async_graphql::Result<Summary> {
        let portfolio = ctx.data::<model::Portfolio>()?;
        Ok(summary::compute(portfolio))
    }

    /// 종목 목록 (1종목 1행, 모든 계좌 보유분 합산 + 미보유 모니터링 종목 포함). 모든 필터는 선택이며 대소문자를 구분하지 않는다.
    async fn stocks(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "자산군 code (equity, cash, gold, bond 등)")] asset_class: Option<String>,
        #[graphql(desc = "기여 비중이 있는 섹터 이름")] sector: Option<String>,
        #[graphql(desc = "보유 여부 필터 (true=보유 중만, false=미보유 모니터링만)")] held: Option<bool>,
        #[graphql(desc = "종목 목표 비중 설정 여부 필터")] has_target: Option<bool>,
        #[graphql(desc = "종목명·티커·메모·태그 부분 일치")] query: Option<String>,
    ) -> async_graphql::Result<Vec<StockView>> {
        let portfolio = ctx.data::<model::Portfolio>()?;
        let filter = StockFilter { asset_class, sector, held, has_target, query };
        Ok(summary::filter_stocks(summary::stock_views(portfolio), &filter))
    }

    /// 보유 잔고 (계좌별 한 행, 평가액 내림차순). 모든 필터는 선택이며 대소문자를 구분하지 않는다.
    #[allow(clippy::too_many_arguments)] // GraphQL 인자를 평평하게 유지 (기존 쿼리 호환)
    async fn holdings(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "종목 id (stocks.id)")] stock_id: Option<i64>,
        #[graphql(desc = "자산군 code (equity, cash, gold, bond 등)")] asset_class: Option<String>,
        #[graphql(desc = "기여 비중이 있는 섹터 이름")] sector: Option<String>,
        #[graphql(desc = "소유자")] owner: Option<String>,
        #[graphql(desc = "계좌 id")] account_id: Option<i64>,
        #[graphql(desc = "계좌 종류")] account_type: Option<AccountType>,
        #[graphql(desc = "종목명·티커·메모 부분 일치")] query: Option<String>,
    ) -> async_graphql::Result<Vec<HoldingView>> {
        let portfolio = ctx.data::<model::Portfolio>()?;
        let filter = HoldingFilter {
            stock_id,
            asset_class,
            sector,
            owner,
            account_id,
            account_type: account_type.map(|t| t.code().to_string()),
            query,
        };
        Ok(summary::filter_holdings(summary::holding_views(portfolio), &filter))
    }

    /// 증권 계좌 (평가액 내림차순, 종목이 없는 계좌 포함). 계좌 미지정 금액은 summary.unassignedAccountValue
    async fn accounts(&self, ctx: &Context<'_>) -> async_graphql::Result<Vec<AccountView>> {
        let portfolio = ctx.data::<model::Portfolio>()?;
        Ok(summary::account_views(portfolio).0)
    }

    /// 목표 설정: 자산군·섹터·섹터 그룹 목표, 환율, 한도 규칙, 전략 원칙 메모
    async fn strategy(&self, ctx: &Context<'_>) -> async_graphql::Result<Strategy> {
        let db = ctx.data::<PortfolioDb>()?;
        ops::strategy(db).await.map_err(gql_err)
    }

    /// 종목의 섹터 비중 변경 이력 (최신순)
    async fn sector_changes(
        &self,
        ctx: &Context<'_>,
        stock_id: Option<i64>,
        #[graphql(default = 50, validator(minimum = 1, maximum = 500))] limit: i64,
    ) -> async_graphql::Result<Vec<SectorChange>> {
        let db = ctx.data::<PortfolioDb>()?;
        model::load_sector_changes(db, stock_id, limit as u64).await.map_err(gql_err)
    }
}
