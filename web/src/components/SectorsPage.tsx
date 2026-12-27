import { useEffect, useState } from 'react'
import type { Dashboard, PortfolioView, SectorView, StockView } from '../api'
import { fmtKrw, fmtPct, fmtPp } from '../format'
import { BenchmarkComparison } from './BenchmarkComparison'
import { SectorHoldings, SectorWatchlist } from './SectorHoldings'
import { StatusBadge } from './StatusBadge'

interface Props {
  data: Dashboard
  view: PortfolioView
  sectorId: string | null
  onSaved: () => Promise<void>
}

function SectorHeading({ sector, applyContribution }: { sector: SectorView; applyContribution: boolean }) {
  const valuation = applyContribution ? sector : sector.fullHoldings
  return <section className="card sector-heading">
    <div>
      <div className="sector-title"><h2>{sector.name}</h2><StatusBadge status={valuation.status} /></div>
      {sector.description && <p className="card-sub">{sector.description}</p>}
      {!applyContribution && <p className="card-sub">이 화면에서는 여러 섹터에 속한 종목도 보유액 전부를 반영합니다.</p>}
    </div>
    <dl className="sector-stats">
      <div><dt>{applyContribution ? '섹터 평가액' : '보유액 합계'}</dt><dd>{fmtKrw(valuation.currentValue)}</dd></div>
      <div><dt>전체 자산 내 비중</dt><dd>{fmtPct(valuation.weightInTotal)}</dd></div>
      <div><dt>위험자산 내 비중</dt><dd>{fmtPct(valuation.weightInEquity)}</dd></div>
      <div><dt>위험자산 내 목표</dt><dd>{fmtPct(sector.targetWeight)} <small>({fmtPp(valuation.diffPp)})</small></dd></div>
    </dl>
  </section>
}

export function SectorsPage({ data, sectorId, view, onSaved }: Props) {
  const [applyContribution, setApplyContribution] = useState(true)
  const { summary, strategy, stocks } = data
  const watched = new Map<string, StockView[]>()
  for (const stock of stocks) {
    if (stock.held) continue
    for (const { sector } of stock.sectorAllocations) {
      const items = watched.get(sector) ?? []
      items.push(stock)
      watched.set(sector, items)
    }
  }
  const benchmarkCodes = new Map(strategy.sectors.map((s) => [s.id, s.benchmarkEtfs]))
  useEffect(() => { if (sectorId) window.scrollTo(0, 0) }, [sectorId])

  if (sectorId != null) {
    const sector = summary.sectors.find((s) => String(s.id) === sectorId)
    const back = <a className="text-link sector-back" href="#sectors">← 섹터 목록</a>
    if (!sector) return <>{back}<p role="status">이 포트폴리오에서 섹터를 찾을 수 없습니다.</p></>
    const byId = new Map(stocks.map((stock) => [stock.id, stock]))
    return <>
      <div className="sector-toolbar">
        {back}
        <button type="button" className="contribution-switch" role="switch" aria-checked={applyContribution}
          onClick={() => setApplyContribution((checked) => !checked)}>
          섹터 기여율 적용 <span aria-hidden="true" />
        </button>
      </div>
      <SectorHeading sector={sector} applyContribution={applyContribution} />
      <div className="sector-overview">
        <SectorHoldings key={sector.id} sector={sector} stocks={byId} applyContribution={applyContribution} />
        <SectorWatchlist watched={watched.get(sector.name) ?? []} />
      </div>
      <BenchmarkComparison key={sector.id} view={view} sector={sector} stocks={byId} applyContribution={applyContribution}
        symbols={benchmarkCodes.get(sector.id) ?? []} valuationDate={summary.settings.valuationDate} onSaved={onSaved} />
    </>
  }

  if (summary.sectors.length === 0) return <section className="card empty-state">
    <h2>등록된 섹터가 없습니다</h2>
    <p><a className="text-link" href="#settings?tab=allocation&sector=all">설정에서 섹터 추가하기</a></p>
  </section>

  return <section aria-labelledby="sectors-heading">
    <header className="card-head">
      <div>
        <h2 id="sectors-heading">섹터별 현황</h2>
        <p className="card-sub">주식 위험자산 {fmtKrw(summary.equityValue)} 기준 · 막대는 현재 비중, 세로선은 목표 비중입니다.</p>
      </div>
      <a className="text-link" href="#settings?tab=allocation&sector=all">섹터 설정</a>
    </header>
    <div className="sector-grid">
      {summary.sectors.map((sector) => {
        const etfs = benchmarkCodes.get(sector.id) ?? []
        return <a key={sector.id} className="card sector-tile" href={`#sectors?view=${view}&sector=${sector.id}`}>
          <div className="sector-title">
            <h3>{sector.name}</h3>
            <StatusBadge status={sector.status} />
            <span aria-hidden="true" className="sector-arrow">›</span>
          </div>
          <p className="sector-description">{sector.description}</p>
          <div className="sector-amount">
            <strong>{fmtKrw(sector.currentValue)}</strong>
            <span>{fmtPct(sector.weightInEquity)} <small> / 목표 {fmtPct(sector.targetWeight, sector.targetWeight % 1 ? 2 : 0)}</small></span>
          </div>
          <div className="sector-meter" aria-hidden="true">
            <span style={{ width: `${Math.min(100, Math.max(0, sector.weightInEquity))}%` }} />
            <i style={{ left: `${sector.targetWeight}%` }} />
          </div>
          <div className="sector-counts">
            <span>보유 {sector.positions.length}개</span>
            <span>관심 {watched.get(sector.name)?.length ?? 0}개</span>
            <span>비교 ETF {etfs.length}개</span>
          </div>
        </a>
      })}
    </div>
    {summary.unclassifiedEquityValue > 0 && <p className="card-sub">섹터 미분류 금액 {fmtKrw(summary.unclassifiedEquityValue)}</p>}
  </section>
}
