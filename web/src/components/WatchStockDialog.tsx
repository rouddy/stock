import { useEffect, useId, useRef, useState, type FormEvent } from 'react'
import { ReviewLinks, confirmSeparateWatch } from './StockResolution'
import { api, type PortfolioView, type StockSearchResult } from '../api'

export function WatchStockDialog({ view, onSaved }: { view: PortfolioView; onSaved: () => Promise<void> }) {
  const titleId = useId()
  const dialog = useRef<HTMLDialogElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const request = useRef<AbortController | null>(null)
  const [query, setQuery] = useState('')
  const [results, setResults] = useState<StockSearchResult[] | null>(null)
  const [searching, setSearching] = useState(false)
  const [adding, setAdding] = useState<string | null>(null)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  useEffect(() => () => request.current?.abort(), [])

  function clearSearch() {
    request.current?.abort()
    request.current = null
    setSearching(false)
    setResults(null)
    setError('')
    setNotice('')
  }

  async function search(event: FormEvent) {
    event.preventDefault()
    const term = query.trim()
    if (!term || searching || adding) return
    const controller = new AbortController()
    request.current = controller
    setSearching(true)
    setError('')
    setNotice('')
    setResults(null)
    try {
      const matches = await api.searchStocks(view, term, controller.signal)
      if (!controller.signal.aborted) setResults(matches)
    } catch (e) {
      if (!controller.signal.aborted) setError(e instanceof Error ? e.message : '종목을 검색하지 못했습니다.')
    } finally {
      if (request.current === controller) {
        request.current = null
        setSearching(false)
      }
    }
  }

  async function add(stock: StockSearchResult) {
    if (adding || stock.registered || !confirmSeparateWatch(stock.unresolved_ids)) return
    setAdding(stock.code)
    setNotice('')
    setError('')
    try {
      const saved = await api.addWatchStock(view, stock.code, stock.unresolved_ids)
      setResults((rows) => rows?.map((row) => row.symbol === stock.symbol ? { ...row, registered: true } : row) ?? null)
      setNotice(`${saved.name}을(를) 모니터링에 추가했습니다.`)
      await onSaved()
    } catch (e) {
      setError(e instanceof Error ? e.message : '종목을 추가하지 못했습니다.')
    } finally {
      setAdding(null)
    }
  }

  return <>
    <button type="button" className="button primary sm" aria-haspopup="dialog" onClick={() => {
      dialog.current?.showModal()
      input.current?.focus()
    }}>+ 모니터링 종목 추가</button>
    <dialog ref={dialog} className="stock-search-dialog" aria-labelledby={titleId}
      onCancel={(event) => { if (adding) event.preventDefault() }}
      onClose={() => { clearSearch(); setQuery('') }}>
      <header>
        <h2 id={titleId}>모니터링 종목 추가</h2>
        <button type="button" className="button sm" disabled={adding !== null}
          onClick={() => dialog.current?.close()}>닫기</button>
      </header>
      <form onSubmit={(event) => void search(event)}>
        <label>종목명 또는 코드
          <input ref={input} className="cell-input" type="search" maxLength={100} value={query} disabled={adding !== null}
            placeholder="예: 삼성전자, 005930, NVDA" onChange={(event) => { setQuery(event.target.value); clearSearch() }} />
        </label>
        <button type="submit" className="button primary" disabled={!query.trim() || searching || adding !== null}>검색</button>
      </form>
      {searching && <p className="muted" role="status">검색 중…</p>}
      {error && <p className="error-banner" role="alert">{error}</p>}
      {notice && <p className="notice-banner" role="status">{notice}</p>}
      {results?.length === 0 && <p className="empty" role="status">검색 결과가 없습니다.</p>}
      {!!results?.length && <ul aria-label="종목 검색 결과">
        {results.map((stock) => <li key={stock.code}>
          <div>
            <strong>{stock.name}</strong>
            <small>{stock.symbol} · {stock.market}</small>
            <ReviewLinks ids={stock.unresolved_ids} symbol={stock.symbol} />
          </div>
          {stock.registered ? <span className="muted">등록됨</span> :
            <button type="button" className="button sm" aria-label={`${stock.name} 모니터링에 추가`}
              disabled={adding !== null} onClick={() => void add(stock)}>{adding === stock.code ? '추가 중…' : '추가'}</button>}
        </li>)}
      </ul>}
    </dialog>
  </>
}
