import { useCallback, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react'
import { api, type PortfolioView, type SectorEtf, type SectorView, type StockView } from '../api'
import { fmtPct } from '../format'
import { Card } from './Cards'
import { RequestError, useEtfNames, useSectorQuery, WeightComparison } from './SectorComparison'

interface Props {
  view: PortfolioView
  sector: SectorView
  stocks: Map<number, StockView>
  applyContribution: boolean
  symbols: string[]
  valuationDate: string | null
  editable: boolean
  onSaved: () => Promise<void>
}

function EtfPanel({ view, sector, stocks, symbol, valuationDate, editable, onSaved, applyContribution }: Omit<Props, 'symbols'> & { symbol: string }) {
  const read = useCallback((signal: AbortSignal) => api.sectorEtf(view, sector.id, symbol, signal), [view, sector.id, symbol])
  const { result, error, retry } = useSectorQuery(read, sector)
  const [pending, setPending] = useState<string | null>(null)
  const [added, setAdded] = useState<{ ticker: string; snapshot: SectorEtf } | null>(null)
  const [failure, setFailure] = useState<{ ticker: string; message: string } | null>(null)

  if (error) return <RequestError message={error} retry={retry} />
  if (!result) return <p className="muted etf-loading" role="status">{symbol} 구성종목을 불러오고 있습니다…</p>

  const watch = async (ticker: string) => {
    if (!result || pending) return
    setPending(ticker)
    setFailure(null)
    try {
      await api.watchEtfStock(view, sector.id, symbol, ticker)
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
    if (!editable) return <span className="muted">미등록</span>
    if (added?.snapshot === result && added.ticker === ticker) return <strong>관심종목</strong>
    return <>
      <button type="button" className="button sm" disabled={pending != null} aria-label={`${ticker} 관심종목 추가`}
        onClick={() => void watch(ticker)}>{pending === ticker ? '추가 중…' : '+ 관심종목'}</button>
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
        <span className="sector-stock-name"><strong>{row.name}</strong>{row.symbol && <small>{row.symbol}</small>}</span>
      </>,
      reference: row.etfWeight,
      holding: row.holding,
      current: applyContribution ? row.currentSectorWeight : row.holding?.fullWeight ?? null,
      diff: applyContribution ? row.currentDiffPp : row.fullDiffPp,
      detail: action(row),
    }))} />
  </>
}

export function EtfComparison({ symbols, ...props }: Props) {
  const { editable, view, sector } = props
  const names = useEtfNames(view, symbols)
  const [selected, setSelected] = useState(symbols[0])
  const active = symbols.includes(selected) ? selected : symbols[0]
  const activeTab = useRef<HTMLButtonElement>(null)
  // 상품명이 로드되거나 선택한 탭이 굵어져도 세로 스크롤을 건드리지 않고 탭 전체를 보여준다.
  useLayoutEffect(() => {
    const tab = activeTab.current
    const list = tab?.parentElement
    if (!tab || !list) return
    const bounds = tab.getBoundingClientRect()
    const frame = list.getBoundingClientRect()
    if (bounds.left < frame.left) list.scrollLeft += Math.floor(bounds.left - frame.left)
    else if (bounds.right > frame.right) list.scrollLeft += Math.ceil(bounds.right - frame.right)
  }, [active, names])
  const settings = editable && <a className="text-link" href={`#settings?tab=allocation&view=${view}&sector=${sector.id}`}>벤치마크 설정</a>
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const last = symbols.length - 1
    const next = event.key === 'ArrowRight' ? (index === last ? 0 : index + 1)
      : event.key === 'ArrowLeft' ? (index === 0 ? last : index - 1)
      : event.key === 'Home' ? 0 : event.key === 'End' ? last : null
    if (next == null) return
    event.preventDefault()
    setSelected(symbols[next])
    document.getElementById(`etf-tab-${symbols[next]}`)?.focus()
  }

  return <Card className="sector-comparison etf-comparison" title="벤치마크 ETF 비교" actions={settings}
    sub={`ETF 상위 10개 종목과 비교합니다. 내 비중은 이 섹터의 모든 종목에 대해 ${props.applyContribution ? '섹터 배정액' : '전체 보유액'}을 기준으로 계산합니다.`}>
    {symbols.length === 0 ? <p className="empty">등록한 벤치마크가 없습니다.{editable && ' 벤치마크 설정에서 비교할 ETF를 추가하세요.'}</p> : <>
      <div className="tabs" role="tablist" aria-label="섹터 벤치마크 ETF">
        {symbols.map((symbol, i) => <button type="button" key={symbol} role="tab" id={`etf-tab-${symbol}`}
          ref={active === symbol ? activeTab : null}
          aria-controls={`etf-panel-${symbol}`} aria-selected={active === symbol} tabIndex={active === symbol ? 0 : -1}
          className={`tab-btn ${active === symbol ? 'active' : ''}`} onClick={() => setSelected(symbol)}
          onKeyDown={(event) => onKeyDown(event, i)}>
          {names.has(symbol) && <span className="etf-tab-name" title={names.get(symbol)}>{names.get(symbol)}</span>}
          {symbol}
        </button>)}
      </div>
      {symbols.map((symbol) => <div key={symbol} role="tabpanel" id={`etf-panel-${symbol}`}
        aria-labelledby={`etf-tab-${symbol}`} tabIndex={0} hidden={symbol !== active}>
        {symbol === active && <EtfPanel symbol={symbol} {...props} />}
      </div>)}
    </>}
  </Card>
}
