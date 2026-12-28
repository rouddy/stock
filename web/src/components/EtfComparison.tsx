import { useCallback, useState } from 'react'
import { api, type SectorEtf } from '../api'
import { ReviewLinks, confirmSeparateWatch } from './StockResolution'
import { fmtPct } from '../format'
import { type ComparisonProps, RequestError, useSectorQuery, WeightComparison } from './SectorComparison'

interface Props extends ComparisonProps {
  symbol: string
  valuationDate: string | null
  onSaved: () => Promise<void>
}

export function EtfComparison({ view, sector, stocks, symbol, valuationDate, onSaved, applyContribution }: Props) {
  const read = useCallback((signal: AbortSignal) => api.sectorEtf(view, sector.id, symbol, signal), [view, sector.id, symbol])
  const { result, error, retry } = useSectorQuery(read, sector)
  const [pending, setPending] = useState<string | null>(null)
  const [added, setAdded] = useState<{ ticker: string; snapshot: SectorEtf } | null>(null)
  const [failure, setFailure] = useState<{ ticker: string; message: string } | null>(null)

  if (error) return <RequestError message={error} retry={retry} />
  if (!result) return <p className="muted etf-loading" role="status">{symbol} 구성종목을 불러오고 있습니다…</p>

  const watch = async (ticker: string, ids: number[]) => {
    if (!result || pending || !confirmSeparateWatch(ids)) return
    setPending(ticker)
    setFailure(null)
    try {
      await api.watchEtfStock(view, sector.id, symbol, ticker, ids)
      setAdded({ ticker, snapshot: result })
      await onSaved()
    } catch (e) {
      setFailure({ ticker, message: e instanceof Error ? e.message : String(e) })
    } finally {
      setPending(null)
    }
  }

  const action = (row: SectorEtf['rows'][number]) => {
    const ticker = row.symbol
    if (row.matchStatus === 'unresolved' || !ticker) return <span className="muted">식별 불가</span>
    if (row.matchStatus === 'matched') return <strong>{row.held ? '보유 중' : '관심종목'}</strong>
    if (row.trackedStockId != null) {
      const stock = stocks.get(row.trackedStockId)
      if (!stock) return <span className="muted">등록된 종목</span>
      return <span title={stock.sectorAllocations.map((a) => a.sector).join(', ')}>
        {stock.sectorAllocations.length ? '다른 섹터' : '미분류'} {stock.held ? '보유' : '관심'}
      </span>
    }
    if (added?.snapshot === result && added.ticker === ticker) return <strong>관심종목</strong>
    return <>
      <button type="button" className="button sm" disabled={pending != null} aria-label={`${ticker} 관심종목 추가`}
        onClick={() => void watch(ticker, row.unresolvedIds)}>{pending === ticker ? '추가 중…' : '+ 관심종목'}</button>
      {failure?.ticker === ticker && <div className="watch-error" role="alert">{failure.message}</div>}
    </>
  }

  const { rows } = result
  const sum = rows.reduce((total, row) => total + row.etfWeight, 0)
  const withoutTicker = sector.positions.filter((p) => !stocks.get(p.stockId)?.symbol).length
  return <>
    <div className="coverage-line">
      <strong>{result.name} · 상위 {rows.length}개 중 {rows.filter((r) => r.held).length}개 보유</strong>
      <span className="etf-dates"><a className="text-link" href={result.sourceUrl} target="_blank" rel="noreferrer">{result.source} 자료 ↗</a>
        {' · '}<span>ETF {result.asOf ?? '기준일 미제공'}</span> · <span>보유 {valuationDate ?? '기준일 미지정'}</span></span>
    </div>
    <p className="card-sub etf-coverage">상위 {rows.length}개 편입 비중 합계 {fmtPct(sum)} · ETF 전체에서 차지하는 비중을 그대로 표시합니다.
      {withoutTicker > 0 && ` 종목코드가 없는 보유 종목 ${withoutTicker}개는 ETF와 대조할 수 없습니다.`}</p>
    {sector.positions.every((p) => (applyContribution ? p.weight : p.fullWeight) == null) &&
      <p className="empty">평가액이 없어 보유 비중과 차이를 계산할 수 없습니다.</p>}
    {added && <p role="status" className="watch-success">{sector.name} 관심종목에 {added.ticker} 추가 완료</p>}
    <WeightComparison reference="ETF" applyContribution={applyContribution} rows={rows.map((row, i) => ({
      key: `${i}-${row.symbol}`,
      stock: <>
        <span className="etf-rank">{i + 1}</span>
        <span className="sector-stock-name">
          <strong>{row.name}</strong>{row.symbol && <small>{row.symbol}</small>}
          {row.providerName && row.providerName !== row.name && <small>ETF 원문 · {row.providerName}</small>}
          {row.symbol && <ReviewLinks ids={row.unresolvedIds} symbol={row.symbol} />}
        </span>
      </>,
      reference: row.etfWeight,
      holding: row.holding,
      current: applyContribution ? row.currentSectorWeight : row.holding?.fullWeight ?? null,
      diff: applyContribution ? row.currentDiffPp : row.fullDiffPp,
      detail: action(row),
    }))} />
  </>
}
