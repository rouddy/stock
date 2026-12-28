//! 저장소 루트의 example/portfolio_allocation_strategy.md (2026-11-06 종가 기준) 내용을 초기 데이터로 넣는다.
//!
//! 보고서에는 보유 수량이 없고 원화 평가액만 있으므로, 원화 평가액을 당시 환율로 나눠
//! 보유 통화 기준 평가액(market_value)으로 저장한다. 이후 환율을 바꾸면 외화 자산의 원화 평가액이 따라 바뀐다.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter};

use crate::portfolio_db::PortfolioDb;
use crate::entity::{account, holding, sector, stock};

use crate::ops::{
    self, AssetClassInput, HoldingInput, MarketDataInput, SectorGroupInput, SectorInput, SettingsInput,
};

const USD_KRW: f64 = 1363.6612;
const JPY_KRW: f64 = 8.6039;
const OWNER: &str = "가족 합산";

const NOTES: &str = r#"## 분류 원칙
- 주식 위험자산은 하나의 주 섹터에만 배정한다. AI를 '사용'한다는 이유가 아니라, AI 가치사슬에서 어떤 제품·서비스로 직접 수익을 내는지를 기준으로 정한다.
- 다른 사업부의 노출은 보조 노출(exposures) 태그로만 기록하고 섹터 합계에 중복 합산하지 않는다.
- JEPQ는 Broad Market이 아닌 Etc / Other Strategies로 분류하고 'Income / Covered Call' 전략 태그로 추적한다.
- 주 섹터는 사업 구조가 바뀔 때만 변경하며, 변경 날짜와 사유를 기록한다. 단기 주가 변동으로 바꾸지 않는다.

## 배분 체계: 자산군 → 주 섹터 → 개별 종목
1. 섹터 목표 금액 = 가족 전체 평가액 × 위험자산 목표 비중 × 섹터 목표 비중
2. 섹터 차액 = 목표 금액 − 현재 섹터 평가액
3. 목표 미달 섹터라도 사업 가설·밸류에이션·재무 상태를 점검한 뒤 매수한다.
4. 목표 초과 섹터는 신규 매수를 줄이거나 중단하고, 신규 납입금으로 비중을 낮추는 방법을 우선한다.
5. 가격 변동으로 생긴 차이를 즉시 매도하지 않고, 정기 점검 때 허용범위·세금·거래비용을 함께 고려한다.

## 개별 종목 한도
- 가족 전체 30%를 크게 넘는 단일 종목은 신규 매수 제한을 검토한다.
- 종목 목표 대비 +3%p 초과 시 신규 매수 중단, +5%p 이상 초과 시 리밸런싱을 검토한다.
- 고변동성 Quantum 개별 종목은 더 보수적인 한도를 적용한다.
- 평가액이 줄었다는 이유만으로 기계적으로 추가 매수하지 않는다.

## 정기 점검 규칙
1. 월별로 주가를 확인하더라도 목표 비중은 매번 바꾸지 않는다.
2. 분기 1회 자산군·주 섹터·개별 종목 비중을 점검한다.
3. 목표에서 크게 벗어나면 신규 투자금 배분부터 조정한다.
4. AI Infrastructure, AI Companies & Platforms는 각각 목표보다 5%p 이상 초과하면 신규 매수를 제한하고, 합산이 위험자산의 51%를 넘으면 집중위험을 재검토한다.
5. Broad Market은 목표 10%를 유지한다. Nasdaq-100 집중 ETF와 JEPQ는 산입하지 않는다.
6. Quantum Computing은 목표 2%, 위험자산 3%를 절대 상한 점검선으로 둔다.
7. Energy + Power / Utilities + Nuclear 합계는 목표 12%, 점검 상한 15%로 관리한다.
8. 채권 10% 안에서 장기국채와 단기채를 구분한다. 장기국채는 현금성 자산이 아니며, 현금 5%는 유동성 목적으로 단기채 ETF와도 구분한다.

## 신규 자금 우선 검토 순서
AI Infrastructure 신규 매수 억제 → Broad Market 코어 구축 → 목표 미달 AI Companies, Robotics, AI Bio, Power, Nuclear 등을 개별 투자 논리에 따라 선별 → 현금·금·채권을 목표 수준으로 보강.
(매수 순서를 기계적으로 고정하는 규칙이 아니라 집중위험 완화를 위한 우선 검토 순서)

## 시드 데이터 메모 (2026-11-06 종가 기준 보고서에서 가져옴)
- 보고서에 보유 수량이 없어 원화 평가액을 당시 환율(USD/KRW 1,363.6612, JPY/KRW 8.6039)로 나눠 보유 통화 평가액으로 저장했다. 수량을 등록하면 시세·환율 API(/api/market-data)로 가격 재평가가 가능하다.
- 보고서에 증권 계좌 정보가 없어 모든 종목을 계좌 미지정으로 저장했다. 계좌 API(/api/accounts)로 계좌를 등록하거나 증권사 엑셀(.xlsx)을 가져와 계좌별 보유 내역을 갱신하세요.
- 본인/배우자 구분이 종목별로 확인되지 않아 소유자를 '가족 합산'으로 저장했다. (보고서 기준 본인 57,041,276원, 배우자 17,687,390원, SGOV는 배우자 보유)
- SOL AI반도체 ETF, Microsoft, Generate Biomedicines, 단기채 펀드, 원화 현금, 'Clearway + FirstEnergy', 'D-Wave + Rigetti' 금액은 섹터·자산군 합계에서 역산한 값이다.
"#;

struct SeedHolding {
    name: &'static str,
    symbol: Option<&'static str>,
    asset_class: &'static str,
    sector: Option<&'static str>,
    currency: &'static str,
    /// 보고서의 원화 평가액
    krw: f64,
    exposures: &'static [&'static str],
    strategy_tags: &'static [&'static str],
    note: Option<&'static str>,
}

#[allow(clippy::too_many_arguments)]
const fn eq(
    name: &'static str,
    symbol: Option<&'static str>,
    sector: &'static str,
    currency: &'static str,
    krw: f64,
    exposures: &'static [&'static str],
    note: Option<&'static str>,
) -> SeedHolding {
    SeedHolding {
        name,
        symbol,
        asset_class: "equity",
        sector: Some(sector),
        currency,
        krw,
        exposures,
        strategy_tags: &[],
        note,
    }
}

const fn other(
    name: &'static str,
    symbol: Option<&'static str>,
    asset_class: &'static str,
    currency: &'static str,
    krw: f64,
    note: Option<&'static str>,
) -> SeedHolding {
    SeedHolding { name, symbol, asset_class, sector: None, currency, krw, exposures: &[], strategy_tags: &[], note }
}

const AI_INFRA: &str = "AI Infrastructure";
const AI_COMP: &str = "AI Companies & Platforms";
const SEMI: &str = "Semiconductor Supply Chain";
const CLOUD: &str = "Cloud Infrastructure";
const AI_SW: &str = "AI Platform / Software";
const PHYS: &str = "Physical AI Compute";
const POWER: &str = "AI Power Demand";

fn holdings() -> Vec<SeedHolding> {
    vec![
        // AI Infrastructure
        eq("NVIDIA", Some("NVDA"), AI_INFRA, "USD", 27_996_510.0, &["AI Compute / Accelerator", SEMI],
           Some("AI 학습·추론 연산에 필요한 GPU와 컴퓨팅 플랫폼 공급")),
        eq("ASML", Some("ASML"), AI_INFRA, "USD", 1_942_876.0, &["Semiconductor Equipment", SEMI],
           Some("첨단 반도체 생산에 필요한 노광장비 공급")),
        eq("삼성전자·우선주", None, AI_INFRA, "KRW", 2_823_900.0, &["Semiconductor / Memory", SEMI],
           Some("보통주(005930)+우선주(005935) 합산 평가액. AI 서버·가속기용 메모리 및 반도체 공급망")),
        eq("SOL AI반도체 ETF", None, AI_INFRA, "KRW", 775_400.0, &["Semiconductor Basket", SEMI],
           Some("평가액은 AI Infrastructure 섹터 합계에서 역산")),
        // AI Companies & Platforms
        eq("Alphabet", Some("GOOGL"), AI_COMP, "USD", 6_215_751.0, &[CLOUD, AI_SW],
           Some("가족 합산. Gemini·검색·YouTube 등 AI 모델과 플랫폼으로 수익화")),
        eq("Palantir", Some("PLTR"), AI_COMP, "USD", 2_187_040.0, &["Enterprise AI Software", AI_SW],
           Some("기업·정부 고객에게 데이터 분석 및 AI 소프트웨어 제공")),
        eq("Microsoft", Some("MSFT"), AI_COMP, "USD", 415_772.0, &[CLOUD, "Enterprise Software", AI_SW],
           Some("Azure + Microsoft 365 Copilot·GitHub Copilot·Dynamics 수익화. 평가액은 섹터 합계에서 역산")),
        // Digital Platforms
        eq("Amazon", Some("AMZN"), "Digital Platforms", "USD", 1_767_987.0, &["AWS / AI Infrastructure", "Advertising", CLOUD],
           Some("전자상거래·물류·광고·구독·AWS 복합 사업. AWS의 AI 인프라 역할은 보조 노출로 추적")),
        // Telecom
        eq("SK텔레콤", Some("017670.KS"), "Telecom / Connectivity", "KRW", 3_885_000.0, &["AI Data Center / AI Services"],
           Some("본업은 통신·연결 서비스. AI 사업은 보조 노출")),
        // Robotics / Physical AI
        eq("ARM", Some("ARM"), "Robotics / Physical AI", "USD", 4_054_650.0, &["Compute IP / Edge AI", PHYS],
           Some("투자 thesis에 따라 로봇·Physical AI의 컴퓨팅/IP 기반으로 관리")),
        eq("KODEX 글로벌로봇(합성)", None, "Robotics / Physical AI", "KRW", 50_360.0, &[PHYS],
           Some("종목코드 미확인으로 CSV 평가액 유지")),
        // AI Bio
        eq("Natera", Some("NTRA"), "AI Bio / Precision Medicine", "USD", 847_297.0, &[], None),
        eq("Tempus AI", Some("TEM"), "AI Bio / Precision Medicine", "USD", 1_037_064.0, &[], None),
        eq("Generate Biomedicines", None, "AI Bio / Precision Medicine", "USD", 53_429.0, &[],
           Some("평가액은 섹터 합계에서 역산")),
        // Energy / Power / Nuclear
        eq("Chevron", Some("CVX"), "Energy", "USD", 1_449_640.0, &[], None),
        eq("Vistra", Some("VST"), "Power / Utilities", "USD", 510_555.0, &[POWER], None),
        eq("Clearway Energy + FirstEnergy", None, "Power / Utilities", "USD", 422_448.0, &[POWER],
           Some("두 종목 합산 역산값(개별 금액 미확인). 수량 확인 후 종목별로 분리 필요")),
        eq("RISE 글로벌원자력", None, "Nuclear", "KRW", 50_000.0, &[POWER], None),
        // IP / Content
        eq("Nintendo", Some("7974.T"), "IP / Content", "JPY", 2_110_881.0, &[], None),
        eq("Disney", Some("DIS"), "IP / Content", "USD", 1_592_074.0, &[], None),
        eq("Sanrio", Some("8136.T"), "IP / Content", "JPY", 627_741.0, &[], None),
        eq("WEBTOON", Some("WBTN"), "IP / Content", "USD", 329_665.0, &[], None),
        // Quantum
        eq("IonQ", Some("IONQ"), "Quantum Computing", "USD", 897_760.0, &[], Some("가족 합산")),
        eq("D-Wave + Rigetti", None, "Quantum Computing", "USD", 385_984.0, &[],
           Some("D-Wave(QBTS)·Rigetti(RGTI) 합산 역산값. 수량 확인 후 종목별로 분리 필요")),
        // Etc / Other Strategies
        SeedHolding {
            strategy_tags: &["Income / Covered Call"],
            ..eq("JEPQ", Some("JEPQ"), "Etc / Other Strategies", "USD", 1_852_534.0, &["Nasdaq-100 Large Cap Growth"],
                 Some("가족 합산. Nasdaq-100 커버드콜·ELN 인컴 전략이라 Broad Market으로 산입하지 않음"))
        },
        eq("현대차", Some("005380.KS"), "Etc / Other Strategies", "KRW", 559_000.0, &[],
           Some("자동차·모빌리티 독립 섹터가 없어 임시 분류")),
        // 채권
        other("Long US Treasury JPY Hedged", Some("2621.T"), "bond", "JPY", 2_805_216.0,
              Some("일본 상장 JPY 환헤지 미국 장기국채 ETF. 금리 민감 — 현금성 자산 아님")),
        other("SGOV", Some("SGOV"), "bond", "USD", 2_055_515.0, Some("배우자 보유. 초단기 미국 국채 ETF")),
        other("단기채 펀드", None, "bond", "KRW", 136_961.0, Some("기존 평가액 유지. 채권 합계에서 역산")),
        // 금
        other("금", None, "gold", "KRW", 2_010_470.0, Some("기존 평가액 유지")),
        // 현금 (원화 잔액은 현금 합계 2,879,185원 − USD 1,693.70 환산액)
        other("원화 현금", None, "cash", "KRW", 569_552.0, Some("현금 합계에서 USD 현금 환산액을 뺀 역산값")),
    ]
}

pub(crate) fn asset_classes() -> Vec<AssetClassInput> {
    let ac = |code: &str, name: &str, target: f64, order: i64| AssetClassInput {
        code: code.into(),
        name: Some(name.into()),
        target_weight: Some(target),
        tolerance_pp: Some(None),
        sort_order: Some(order),
    };
    vec![ac("equity", "주식 위험자산", 80.0, 1), ac("cash", "현금", 5.0, 2), ac("gold", "금", 5.0, 3), ac("bond", "채권", 10.0, 4)]
}

pub(crate) fn sector_groups() -> Vec<SectorGroupInput> {
    vec![
        SectorGroupInput {
            name: "AI 합산 (Infrastructure + Companies)".into(),
            new_name: None,
            description: Some("합산이 위험자산의 51%를 넘으면 집중위험 재검토".into()),
            sectors: Some(vec![AI_INFRA.into(), AI_COMP.into()]),
            target_weight: Some(Some(46.0)),
            max_weight: Some(Some(51.0)),
        },
        SectorGroupInput {
            name: "에너지·전력·원자력".into(),
            new_name: None,
            description: Some("Energy + Power / Utilities + Nuclear 합계 목표 12%, 점검 상한 15%".into()),
            sectors: Some(vec!["Energy".into(), "Power / Utilities".into(), "Nuclear".into()]),
            target_weight: Some(Some(12.0)),
            max_weight: Some(Some(15.0)),
        },
    ]
}

pub(crate) fn sectors() -> Vec<SectorInput> {
    let s = |name: &str, target: f64, max: Option<f64>, desc: &str| SectorInput {
        name: name.into(),
        new_name: None,
        description: Some(desc.into()),
        benchmark_etfs: None,
        target_weight: Some(target),
        max_weight: Some(max),
        tolerance_pp: None,
        sort_order: None,
    };
    vec![
        s(AI_INFRA, 23.0, None, "AI 학습·추론에 필요한 연산·반도체·장비 공급 (GPU, 노광장비, 메모리, 반도체 ETF)"),
        s(AI_COMP, 23.0, None, "AI 모델·플랫폼·기업용 AI 소프트웨어를 직접 수익화하는 기업"),
        s("Digital Platforms", 5.0, None, "전자상거래·광고·구독·클라우드가 결합된 복합 플랫폼. AWS 등 AI 인프라 노출은 보조 노출로만 추적"),
        s("Telecom / Connectivity", 3.0, None, "통신·연결 서비스 중심 기업. AI 데이터센터·서비스는 보조 노출"),
        s("Robotics / Physical AI", 10.0, None, "로봇·Physical AI 및 그 컴퓨팅/IP 기반"),
        s("AI Bio / Precision Medicine", 5.0, None, "AI 기반 바이오·정밀의료"),
        s("Energy", 4.0, None, "석유·가스 등 에너지"),
        s("Power / Utilities", 4.0, None, "전력·유틸리티. 데이터센터 전력 수요 노출"),
        s("Nuclear", 4.0, None, "원전 운영·우라늄/연료·SMR. 세부 사업 단계와 수익모델을 나눠 점검"),
        s("IP / Content", 5.0, None, "게임·캐릭터·미디어 IP와 콘텐츠"),
        s("Quantum Computing", 2.0, Some(3.0), "양자컴퓨팅. 위험자산 3%를 절대 상한 점검선으로 관리"),
        s("Broad Market", 10.0, None, "S&P 500, 미국 전체시장, 글로벌 전체시장 등 광범위 지수형 ETF. Nasdaq-100 집중 ETF·JEPQ 제외"),
        s("Etc / Other Strategies", 2.0, None, "JEPQ(커버드콜 인컴) 및 별도 목표가 없는 기타 소액 보유"),
    ]
}

/// 데이터가 이미 있으면 force 없이는 거부한다.
pub async fn seed_example(db: &PortfolioDb, force: bool) -> Result<()> {
    let txn = db.begin_write().await?;
    let existing = holding::Entity::find().filter(holding::Column::PortfolioId.eq(txn.id)).count(&txn.conn).await?
        + stock::Entity::find().filter(stock::Column::PortfolioId.eq(txn.id)).count(&txn.conn).await?
        + sector::Entity::find().filter(sector::Column::PortfolioId.eq(txn.id)).count(&txn.conn).await?
        + account::Entity::find().filter(account::Column::PortfolioId.eq(txn.id)).count(&txn.conn).await?;
    if existing > 0 && !force {
        bail!("이미 데이터가 있습니다. 덮어쓰려면 --force 옵션을 사용하세요 (기존 종목·계좌·섹터·이력이 삭제됩니다)");
    }

    txn.conn.execute_raw(txn.statement("UPDATE portfolio_stocks SET parent_id=NULL WHERE portfolio_id=? AND parent_id IS NOT NULL")).await?;
    for table in ["holdings", "stocks", "accounts", "sector_changes", "sector_group_members", "sector_groups", "sectors"] {
        let query = format!("DELETE FROM portfolio_{table} WHERE portfolio_id=?");
        txn.conn.execute_raw(txn.statement(&query)).await?;
    }
    txn.conn.execute_raw(txn.statement(
        "DELETE FROM portfolio_asset_classes WHERE portfolio_id=? AND code NOT IN ('equity', 'cash', 'gold', 'bond')"
    )).await?;
    txn.conn.execute_raw(txn.statement(
        "DELETE FROM portfolio_fx_rates WHERE portfolio_id=? AND currency <> 'KRW'"
    )).await?;
    if txn.conn.get_database_backend() == sea_orm::DbBackend::Sqlite {
        txn.conn.execute_raw(txn.statement(
            "UPDATE portfolios SET holding_seq=0,stock_seq=0,account_seq=0,sector_seq=0,sector_group_seq=0,sector_change_seq=0 WHERE id=?"
        )).await?;
    }
    txn.commit().await?;

    ops::update_settings(
        db,
        SettingsInput {
            title: Some("가족 포트폴리오".into()),
            strategy_revised_at: Some(Some("2026-11-08".into())),
            single_holding_max_weight: Some(30.0),
            holding_buy_stop_pp: Some(3.0),
            holding_rebalance_pp: Some(5.0),
            rebalance_band_pp: Some(5.0),
            notes: Some(NOTES.into()),
        },
    )
    .await?;

    ops::update_market_data(
        db,
        MarketDataInput {
            valuation_date: Some("2026-11-06".into()),
            fx_rates: Some(BTreeMap::from([("USD".into(), USD_KRW), ("JPY".into(), JPY_KRW)])),
            prices: None,
        },
    )
    .await?;

    ops::upsert_asset_classes(db, asset_classes()).await?;
    ops::upsert_sectors(db, sectors()).await?;
    ops::upsert_sector_groups(db, sector_groups()).await?;

    let fx = |c: &str| match c {
        "USD" => USD_KRW,
        "JPY" => JPY_KRW,
        _ => 1.0,
    };
    let mut inputs: Vec<HoldingInput> = holdings()
        .into_iter()
        .map(|h| HoldingInput {
            name: Some(h.name.into()),
            symbol: Some(h.symbol.map(Into::into)),
            owner: Some(OWNER.into()),
            asset_class: Some(h.asset_class.into()),
            sector: Some(h.sector.map(Into::into)),
            currency: Some(h.currency.into()),
            market_value: Some(h.krw / fx(h.currency)),
            exposures: Some(h.exposures.iter().map(|s| s.to_string()).collect()),
            strategy_tags: Some(h.strategy_tags.iter().map(|s| s.to_string()).collect()),
            note: Some(h.note.map(Into::into)),
            ..Default::default()
        })
        .collect();
    // USD 현금은 수량을 알고 있으므로 수량 × 1달러로 저장
    inputs.push(HoldingInput {
        name: Some("달러 현금".into()),
        owner: Some(OWNER.into()),
        asset_class: Some("cash".into()),
        currency: Some("USD".into()),
        quantity: Some(Some(1693.70)),
        price: Some(Some(1.0)),
        ..Default::default()
    });
    ops::upsert_holdings(db, inputs).await?;
    Ok(())
}
