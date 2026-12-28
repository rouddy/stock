import { useEffect, useRef, useState } from 'react'
import { api, type ManagedStock, type StockSearchResult } from '../api'
import { fmtMoney, fmtNum } from '../format'

export function StockLookup({ stock, busy, onSelect }: {
  stock: ManagedStock; busy: boolean; onSelect: (result: StockSearchResult) => void
}) {
  const [query, setQuery] = useState(stock.name.slice(0, 100))
  const [results, setResults] = useState<StockSearchResult[] | null>(null)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(false)
  const request = useRef<AbortController | null>(null)
  useEffect(() => () => request.current?.abort(), [])

  async function search() {
    const term = query.trim()
    if (loading || busy || !term) return
    const controller = new AbortController()
    request.current = controller
    setLoading(true)
    setError('')
    setResults(null)
    try {
      const items = await api.searchStocks('personal', term, controller.signal)
      if (!controller.signal.aborted) setResults(items)
    } catch (e) {
      if (!controller.signal.aborted) setError(e instanceof Error ? e.message : '검색에 실패했습니다.')
    } finally {
      if (!controller.signal.aborted) setLoading(false)
    }
  }

  return <div>
    <div className="ticker-tools">
      <label htmlFor="resolution-query">네이버 종목명</label>
      <input id="resolution-query" type="search" className="cell-input" maxLength={100} value={query}
        placeholder="짧은 이름 또는 코드" disabled={busy || loading} onChange={e => {
          setQuery(e.currentTarget.value)
          setResults(null)
          setError('')
        }} onKeyDown={e => {
          if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
            e.preventDefault()
            void search()
          }
        }} />
      <button type="button" className="button sm" disabled={busy || loading || !query.trim()} onClick={() => void search()}>
        {loading ? '검색 중…' : '종목명 검색'}
      </button>
    </div>
    {error && <div className="error-banner" role="alert">{error}</div>}
    {results?.length === 0 && <p className="card-sub" role="status">결과가 없습니다. 이름 일부 또는 티커로 다시 검색해 보세요.</p>}
    {!!results?.length && <div className="resolution-results">
      {results.map(item => <div key={item.code} className="ticker-tools">
        <strong>{item.name}</strong><span>{item.symbol} · {item.market}</span>
        <button type="button" className="button sm" disabled={busy} onClick={() => {
          onSelect(item)
          setResults(null)
        }}>{item.registered && !stock.symbol ? '대표 종목으로 선택' : '이 티커 선택'}</button>
      </div>)}
    </div>}
  </div>
}

export function StockPositions({ stock, busy, onSplit }: {
  stock: ManagedStock; busy: boolean; onSplit: (account: number) => void
}) {
  const split = !stock.symbol && !stock.parent_id && new Set(stock.positions.map(p => p.account_id)).size > 1
  if (!stock.positions.length) return <p className="card-sub">현재 원본에 잔고가 없습니다.</p>
  return <div>
    {stock.positions.map((p, i) => (
      <div key={i} className="ticker-tools">
        <span>{p.company ?? '계좌 미지정'} {p.account_number} · {p.currency} {p.quantity != null && `· 수량 ${fmtNum(p.quantity, 8)} `}· {fmtMoney(p.market_value, p.currency)}</span>
        {split && p.account_id != null && stock.positions.findIndex(r => r.account_id === p.account_id) === i &&
          <button type="button" className="button sm" disabled={busy} onClick={() => {
            if (p.account_id != null && window.confirm(`${p.company} ${p.account_number} 잔고를 별도 원본으로 분리할까요? 섹터와 메모는 복사되며 목표 비중은 기존 원본에 남습니다.`)) onSplit(p.account_id)
          }}>이 계좌 분리</button>}
      </div>
    ))}
    {split && <p className="card-sub">저장하면 위 계좌 모두에 적용됩니다. 다른 종목이 섞여 있다면 해당 계좌를 먼저 분리하세요.</p>}
  </div>
}
