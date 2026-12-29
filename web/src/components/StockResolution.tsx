import { useEffect, useRef, useState } from 'react'
import { api, type ManagedStock, type LinkChoices, type StockSearchResult } from '../api'
import { fmtMoney, fmtNum, fmtSectorAllocations } from '../format'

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

export const defaultChoices: LinkChoices = { copy_sectors: false, copy_target: false, copy_note: false, reason: '' }

export function LinkSettings({ source, target, linked, choices, busy, onChange }: {
  source: ManagedStock; target: ManagedStock; linked: ManagedStock[]; choices: LinkChoices
  busy: boolean; onChange: (choices: LinkChoices) => void
}) {
  const fields = [
    ['copy_sectors', '섹터 배분', (s: ManagedStock) => fmtSectorAllocations(s.sector_allocations)],
    ['copy_target', '목표 비중', (s: ManagedStock) => s.target_weight == null ? '미지정' : `${fmtNum(s.target_weight, 8)}%`],
    ['copy_note', '메모', (s: ManagedStock) => s.note || '없음'],
  ] as const
  const copying = fields.some(([key]) => choices[key])
  return <>
    <div className="table-wrap">
      <table className="data review-table link-settings">
        <thead><tr><th>항목</th><th>원본 · {source.name}</th><th>대표 · {target.display_name ?? target.name}</th><th>적용</th></tr></thead>
        <tbody>
          {fields.map(([key, title, read]) => (
            <tr key={key}>
              <td data-label="항목">{title}</td><td data-label="원본">{read(source)}</td><td data-label="대표">{read(target)}</td>
              <td data-label="적용">{read(source) === read(target) ? '동일' : (
                <select className="cell-select" value={choices[key] ? 'copy' : 'keep'} disabled={busy || source.parent_id === target.id}
                  aria-label={`${title} 적용`} onChange={e => onChange({ ...choices, [key]: e.target.value === 'copy' })}>
                  <option value="keep">대표 유지</option><option value="copy">원본 복사</option>
                </select>
              )}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
    <p className="card-sub">선택한 항목만 원본 값으로 대표에 덮어씁니다. 목표 비중은 합산하지 않습니다.</p>
    {copying && <>
      <div className="notice-banner">연결을 해제해도 복사한 대표 설정은 유지됩니다.
        {!!linked.length && ` 함께 변경되는 연결 원본 · ${linked.map(s => s.name).join(', ')}`}
      </div>
      <div className="ticker-tools">
        <label htmlFor="copy-reason">설정 복사 사유</label>
        <input className="cell-input" id="copy-reason" value={choices.reason} maxLength={220} required disabled={busy}
          onChange={e => onChange({ ...choices, reason: e.target.value })} />
      </div>
    </>}
  </>
}

export function ReviewLinks({ ids, symbol }: { ids: number[]; symbol: string }) {
  if (ids.length === 0) return null
  return <small className="review-links">
    비슷한 미확인 보유 주식
    {ids.map(id => <a key={id} className="text-link" href={`#settings?${new URLSearchParams({
      tab: 'tickers', source: String(id), ticker: symbol,
    })}`}>원본 ID {id} 확인</a>)}
  </small>
}

export function confirmSeparateWatch(ids: number[]) {
  return !ids.length || window.confirm(`비슷한 미확인 보유 주식(ID ${ids.join(', ')})이 있습니다. 원본과 별개의 관심종목으로 추가할까요? 같은 주식이면 취소하고 원본을 확인하세요.`)
}
