import { useCallback, useState } from 'react'
import { api, type PortfolioView, type SectorView, type StockView } from '../api'
import { fmtKrw, fmtKrwCompact, fmtMultiple, fmtPct } from '../format'
import { Card } from './Cards'
import { HoldingAmount, RequestError, useSectorQuery, WeightComparison } from './SectorComparison'

interface Props {
  view: PortfolioView
  sector: SectorView
  stocks: Map<number, StockView>
  applyContribution: boolean
}

function MarketCapRows({ view, sector, stocks, applyContribution }: Props) {
  const [order, setOrder] = useState('high')
  const read = useCallback((signal: AbortSignal) => api.sectorMarketCaps(view, sector.id, signal), [view, sector.id])
  const { result, error, retry } = useSectorQuery(read, sector)
  if (error) return <RequestError message={error} retry={retry} />
  if (!result) return <p className="muted" role="status">시가총액을 조회하고 있습니다…</p>

  const { incomplete, rows } = result
  const coverage = applyContribution ? result.coverage : result.fullCoverage
  const coveredIds = new Set(rows.flatMap((r) => r.stockIds))
  const missing = sector.positions.filter((p) => !coveredIds.has(p.stockId)).map((p) => stocks.get(p.stockId)?.name).filter(Boolean)
  const dates = [...new Set(rows.map((r) => r.asOf))].sort()
  const sorted = rows.map((row) => ({
    ...row,
    weight: applyContribution ? row.holdingWeight : row.holding.fullWeight,
    diff: applyContribution ? row.diffPp : row.fullDiffPp,
    multiple: applyContribution ? row.multiple : row.fullMultiple,
  })).sort((a, b) => {
    if (order === 'low') return a.multiple - b.multiple
    if (order === 'holding') return (b.weight ?? 0) - (a.weight ?? 0)
    if (order === 'gap') return Math.abs(b.diff) - Math.abs(a.diff)
    return b.multiple - a.multiple
  })
  return <>
    {incomplete && <RequestError message="일부 시가총액 또는 ETF 목록을 불러오지 못했습니다." retry={retry} />}
    {rows.length > 0 && <div className="coverage-line">
      <div>
        <strong>보유 {sector.positions.length}개 중 {coveredIds.size}개 반영 · {applyContribution ? '섹터 배정액' : '전체 보유액'}의 {fmtPct(coverage)}</strong>
        <p className="card-sub">네이버페이 증권 · 시총 기준일 {dates.join(' / ')}</p>
      </div>
      {rows.length > 1 && <select className="cell-select" aria-label="시가총액 비교 정렬" value={order}
        onChange={(event) => setOrder(event.target.value)}>
        <option value="high">시총 대비 배수 높은 순</option>
        <option value="low">시총 대비 배수 낮은 순</option>
        <option value="gap">비중 차이 큰 순 (절댓값)</option>
        <option value="holding">보유 비중 높은 순</option>
      </select>}
    </div>}
    {rows.length === 0 && <p className="empty">비교할 수 있는 시가총액 정보가 없습니다.</p>}
    {rows.length === 1 && <p className="empty">
      {stocks.get(rows[0].stockIds[0])?.name} · 시총 {fmtKrwCompact(rows[0].marketCapKrw)}
      <HoldingAmount holding={rows[0].holding} applyContribution={applyContribution} />
      시가총액을 확인한 기업이 두 곳 이상이면 상대 비중을 비교할 수 있습니다.
    </p>}
    {rows.length > 1 && <WeightComparison reference="시총" applyContribution={applyContribution} rows={sorted.map((row) => {
      const company = stocks.get(row.stockIds[0])
      return {
        key: row.stockIds.join(','),
        stock: <span className="sector-stock-name">
          <strong>{company?.name}{row.stockIds.length > 1 && ` (${row.stockIds.length}건 합산)`}</strong>
          <small title={fmtKrw(row.marketCapKrw)}>{company?.symbol} · 시총 {fmtKrwCompact(row.marketCapKrw)}
            {dates.length > 1 && ` · ${row.asOf}`}</small>
        </span>,
        reference: row.marketCapWeight,
        holding: row.holding,
        current: row.weight,
        diff: row.diff,
        detail: <span className="weight-multiple"><small>시총 대비</small> <strong>{fmtMultiple(row.multiple)}</strong></span>,
      }
    })} />}
    {missing.length > 0 && <p className="card-sub comparison-excluded">비교 제외 {missing.join(', ')} · ETF, 종목코드·시총 미확인 또는 평가액이 없는 종목</p>}
  </>
}

export function MarketCapComparison(props: Props) {
  return <Card className="sector-comparison" title="시가총액 대비 보유 비중"
    sub={`시총을 확인한 기업끼리 시가총액과 ${props.applyContribution ? '섹터 배정액' : '전체 보유액'}을 각각 100%로 환산합니다.`}>
    {props.sector.positions.length === 0
      ? <p className="empty">보유 종목이 생기면 시가총액 비중과 비교할 수 있습니다.</p>
      : <MarketCapRows {...props} />}
  </Card>
}
