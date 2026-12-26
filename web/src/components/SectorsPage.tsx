import { useEffect, useState } from 'react'
import type { Dashboard, PortfolioView, SectorView, StockView } from '../api'
import { fmtKrw, fmtPct, fmtPp, fmtWeight } from '../format'
import { Card } from './Cards'
import { EtfComparison } from './EtfComparison'
import { MarketCapComparison } from './MarketCapComparison'
import { SectorDonut, type SectorHolding } from './SectorDonut'
import { StatusBadge } from './StatusBadge'

interface Props {
  data: Dashboard
  view: PortfolioView
  editable: boolean
  sectorId: string | null
  onSaved: () => Promise<void>
}

function allocation(stock: StockView, sector: SectorView) {
  return stock.sectorAllocations.find((a) => a.sector === sector.name)?.weight
}

function StockName({ stock }: { stock: StockView }) {
  return <span className="sector-stock-name">
    <strong>{stock.name}</strong>
    {stock.symbol && <small>{stock.symbol}</small>}
  </span>
}

// 시총 확인 여부와 관계없이 도넛과 보유 종목 표에 같은 금액·비중·순서를 사용한다.
function sectorHoldings(sector: SectorView, stocks: Map<number, StockView>, applyContribution: boolean) {
  const holdings = sector.positions.flatMap((position, index) => {
    const stock = stocks.get(position.stockId)
    if (!stock) return []
    return [{
      stock,
      weight: applyContribution ? position.weight : position.fullWeight,
      valueKrw: applyContribution ? position.valueKrw : stock.valueKrw,
      colorIndex: index,
    }]
  })
  if (!applyContribution) holdings.sort((a, b) => (b.weight ?? 0) - (a.weight ?? 0) || a.stock.id - b.stock.id)
  return holdings
}

function SectorStocks({ sector, holdings, watched, applyContribution }: {
  sector: SectorView
  holdings: SectorHolding[]
  watched: StockView[]
  applyContribution: boolean
}) {
  return <div className="grid two sector-stocks">
    <Card title={`보유 종목 ${holdings.length}개`} sub={applyContribution
      ? '계좌별 보유액을 합산한 뒤 이 섹터의 기여율을 적용했습니다.'
      : '이 섹터에 속한 종목의 계좌별 보유액을 전액 합산했습니다.'}>
      {holdings.length === 0 ? <p className="empty">보유 종목이 없습니다.</p> :
        <div className="table-wrap">
          <table className="data">
            <thead><tr>
              <th>종목</th>
              {applyContribution && <th className="num">기여율</th>}
              <th className="num">{applyContribution ? '배정액' : '보유액'}</th>
              <th className="num">섹터 내 비중</th>
            </tr></thead>
            <tbody>
              {holdings.map(({ stock, weight, valueKrw }) => {
                const portion = allocation(stock, sector)
                return <tr key={stock.id}>
                  <td><StockName stock={stock} /></td>
                  {applyContribution && <td className="num">{portion == null ? '—' : fmtPct(portion, portion % 1 ? 2 : 0)}</td>}
                  <td className="num">{fmtKrw(valueKrw)}</td>
                  <td className="num strong">{weight == null ? '—' : fmtWeight(weight)}</td>
                </tr>
              })}
            </tbody>
          </table>
        </div>}
    </Card>
    <Card title={`관심종목 ${watched.length}개`} sub="이 섹터에 등록한 미보유 종목입니다.">
      {watched.length === 0 ? <p className="empty">등록한 관심종목이 없습니다.</p> :
        <div className="table-wrap">
          <table className="data">
            <thead><tr><th>종목</th><th className="num">전체 자산 내 목표</th><th>메모</th></tr></thead>
            <tbody>{watched.map((stock) => <tr key={stock.id}>
              <td><StockName stock={stock} /></td>
              <td className="num">{stock.targetWeight == null ? '—' : fmtPct(stock.targetWeight)}</td>
              <td className="sector-note">{stock.note || '—'}</td>
            </tr>)}</tbody>
          </table>
        </div>}
    </Card>
  </div>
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

export function SectorsPage({ data, sectorId, view, editable, onSaved }: Props) {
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
    const holdings = sectorHoldings(sector, byId, applyContribution)
    const comparison = { view, sector, stocks: byId, applyContribution }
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
        <SectorDonut key={sector.id} holdings={holdings} applyContribution={applyContribution}
          total={applyContribution ? sector.currentValue : sector.fullHoldings.currentValue} />
        <MarketCapComparison {...comparison} />
      </div>
      <SectorStocks sector={sector} holdings={holdings} applyContribution={applyContribution} watched={watched.get(sector.name) ?? []} />
      <EtfComparison key={sector.id} {...comparison} symbols={benchmarkCodes.get(sector.id) ?? []}
        valuationDate={summary.settings.valuationDate} editable={editable} onSaved={onSaved} />
    </>
  }

  if (summary.sectors.length === 0) return <section className="card empty-state">
    <h2>등록된 섹터가 없습니다</h2>
    {editable && <p><a className="text-link" href="#settings?tab=allocation&sector=all">설정에서 섹터 추가하기</a></p>}
  </section>

  return <section aria-labelledby="sectors-heading">
    <header className="card-head">
      <div>
        <h2 id="sectors-heading">섹터별 현황</h2>
        <p className="card-sub">주식 위험자산 {fmtKrw(summary.equityValue)} 기준 · 막대는 현재 비중, 세로선은 목표 비중입니다.</p>
      </div>
      {editable && <a className="text-link" href="#settings?tab=allocation&sector=all">섹터 설정</a>}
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
