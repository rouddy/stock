import { useEffect, useRef, useState, type FormEvent } from 'react'
import { api, type AssetClassConfig, type ManagedStock, type TickerQuote } from '../api'
import { StockLookup, StockPositions, LinkSettings, defaultChoices } from './StockResolution'
import { StockRecheck } from './StockRecheck'
import { fmtNum } from '../format'

type Mode = 'ticker' | 'parent' | 'name'
type Edit = { stock: ManagedStock; mode: Mode }

function originalValue({ stock, mode }: Edit) {
  if (mode === 'parent') return stock.parent_id?.toString() ?? ''
  if (mode === 'name') return stock.display_name ?? ''
  return stock.symbol ?? ''
}

function label(stock: ManagedStock) {
  return stock.display_name ?? stock.name
}

export function StockTickers({ active, sourceId, suggestedTicker, systemAdmin, assetClasses, onDirtyChange, onBusyChange, onSaved }: {
  active: boolean
  sourceId: string | null
  suggestedTicker: string | null
  systemAdmin: boolean
  assetClasses: AssetClassConfig[]
  onDirtyChange: (dirty: boolean) => void
  onBusyChange: (busy: boolean) => void
  onSaved: () => Promise<void>
}) {
  const [stocks, setStocks] = useState<ManagedStock[]>([])
  const focusId = useRef<number | null>(sourceId ? Number(sourceId) : null)
  const suggestion = useRef(suggestedTicker?.slice(0, 24) ?? '')
  const [search, setSearch] = useState('')
  const [filter, setFilter] = useState('all')
  const [edit, setEdit] = useState<Edit | null>(null)
  const [shareBroker, setShareBroker] = useState<string | null>(null)
  const [choices, setChoices] = useState(defaultChoices)
  const [draft, setDraft] = useState('')
  const [quote, setQuote] = useState<TickerQuote | null>(null)
  const [pending, setPending] = useState<'check' | 'save' | null>(null)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  const [listError, setListError] = useState('')
  const [loading, setLoading] = useState(true)
  const [revision, setRevision] = useState(0)
  const value = edit?.mode === 'ticker' ? draft.trim().toUpperCase() : draft.trim()
  const copy = choices.copy_sectors || choices.copy_target || choices.copy_note
  const dirty = edit != null && value !== originalValue(edit)

  useEffect(() => {
    onBusyChange(pending !== null)
    return () => onBusyChange(false)
  }, [pending, onBusyChange])

  useEffect(() => {
    onDirtyChange(dirty)
    return () => onDirtyChange(false)
  }, [dirty, onDirtyChange])

  useEffect(() => {
    if (!active) return
    let live = true
    setLoading(true)
    setListError('')
    void api.managedStocks().then(rows => {
      if (live) {
        setStocks(rows)
        const source = rows.find(r => r.id === focusId.current)
        if (source && !source.symbol && !source.parent_id && source.asset_class === 'equity') {
          setEdit({ stock: source, mode: 'ticker' })
          setDraft(suggestion.current)
        }
        suggestion.current = ''
        focusId.current = null
      }
    }).catch(err => {
      if (live) setListError(err instanceof Error ? err.message : '종목 목록을 불러오지 못했습니다')
    }).finally(() => {
      if (live) setLoading(false)
    })
    return () => { live = false }
  }, [active, revision])

  const names = new Map(assetClasses.map(assetClass => [assetClass.code, assetClass.name]))
  const byId = new Map(stocks.map(stock => [stock.id, stock]))
  const parents = stocks.filter(s => s.asset_class === 'equity' && s.symbol && s.parent_id == null)
    .sort((a, b) => a.symbol!.localeCompare(b.symbol!))
  const linked = stocks.filter(s => s.parent_id != null)
  const missing = stocks.filter(s => s.asset_class === 'equity' && !s.symbol && s.parent_id == null)
  const unresolved = missing.filter(s => s.positions.length)
  const term = search.trim().toUpperCase()
  const rows = stocks.filter(stock => {
    const parent = stock.parent_id != null ? byId.get(stock.parent_id) : undefined
    const status = stock.symbol ? 'ticker' : stock.parent_id != null ? 'linked' : 'missing'
    return (filter === 'all' || (filter === 'held' ? unresolved.includes(stock) : filter === 'missing' ? missing.includes(stock) : filter === status)) &&
      [stock.name, stock.display_name, stock.symbol, String(stock.id), parent?.symbol, parent?.name, parent?.display_name, ...stock.positions.flatMap(p => [p.company, p.account_number])]
        .some(text => text?.toUpperCase().includes(term))
  })
  const busy = pending != null || loading
  const duplicate = quote && parents.find(s => s.id !== edit?.stock.id && (s.symbol_key ?? s.symbol) === quote.symbol)
  const selectedParent = edit?.mode === 'parent' && value ? parents.find(s => s.id === Number(value)) : null
  const children = edit && linked.filter(s => s.parent_id === edit.stock.id)

  function open(next: Edit | null, initial?: string) {
    focusId.current = null
    setShareBroker(null)
    setChoices(defaultChoices)
    setEdit(next)
    setDraft(initial ?? (next ? originalValue(next) : ''))
    setQuote(null)
    setError('')
    setMessage('')
  }

  function begin(stock: ManagedStock, mode: Mode) {
    if (dirty && !window.confirm('저장하지 않은 변경사항을 버리고 다른 항목을 편집할까요?')) return
    open({ stock, mode })
  }

  function change(next: string) {
    setShareBroker(null)
    setChoices(defaultChoices)
    setDraft(next)
    setQuote(null)
    setError('')
  }

  async function split(stock: ManagedStock, account: number) {
    setPending('save')
    setError('')
    try {
      const { id } = await api.splitStock(stock, account)
      open(null)
      focusId.current = id
      setRevision(current => current + 1)
      setMessage(`선택한 계좌를 종목 ID ${id}로 분리했습니다. 새 원본을 확인하세요.`)
      await onSaved()
    } catch (err) {
      setError(err instanceof Error ? err.message : '계좌를 분리하지 못했습니다.')
    } finally {
      setPending(null)
    }
  }

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (!edit || !dirty || busy) return
    const { stock, mode } = edit
    setError('')
    if (mode === 'ticker' && !quote) {
      if (!value) return
      setPending('check')
      try {
        setQuote(await api.checkTicker(value))
      } catch (err) {
        setError(err instanceof Error ? err.message : '네이버 시세를 조회하지 못했습니다')
      } finally {
        setPending(null)
      }
      return
    }
    if (mode === 'parent' && selectedParent === undefined) {
      setError('선택한 대표 종목이 변경됐습니다. 목록을 새로고침하세요.')
      return
    }

    if (shareBroker !== null && !window.confirm(`‘${stock.name}’을 ${shareBroker || '모든 증권사'}의 공유 별칭으로 등록할까요? 다른 사용자가 잔고를 가져올 때 적용됩니다.`)) return
    setPending('save')
    try {
      let updated: ManagedStock
      let feedback: string
      if (mode === 'parent') {
        const result = await api.saveStockParent(stock, selectedParent ?? null, choices, shareBroker)
        updated = { ...stock, ...result }
        feedback = selectedParent
          ? `${stock.name} → ${label(selectedParent)} (${selectedParent.symbol}) 연결을 저장했습니다.`
          : `${stock.name}의 대표 종목 연결을 해제했습니다.`
      } else if (mode === 'name') {
        const result = await api.saveStockDisplayName(stock, value)
        updated = { ...stock, ...result }
        feedback = `${stock.symbol} 표시명 ‘${label(updated)}’ 저장 완료`
      } else {
        if (!quote || duplicate) return
        const result = await api.saveTicker(stock, quote.symbol, shareBroker)
        updated = { ...stock, symbol: result.symbol, symbol_key: result.symbol }
        feedback = `${stock.name} 티커 ${result.symbol} 저장 완료`
      }
      setStocks(previous => previous.map(row => row.id === stock.id ? updated : row))
      open(null)
      setRevision(current => current + 1)
      setMessage(feedback)
      await onSaved()
    } catch (err) {
      setError(err instanceof Error ? err.message : '종목 정보를 저장하지 못했습니다')
    } finally {
      setPending(null)
    }
  }

  const checking = edit?.mode === 'ticker' && !quote
  return <>
    <div className="ticker-tools">
      <input className="cell-input" type="search" aria-label="종목명·티커·ID 검색" placeholder="종목명·티커·ID 검색"
        value={search} onChange={event => setSearch(event.target.value)} />
      <select className="cell-select" value={filter} aria-label="종목 연결 상태" onChange={event => setFilter(event.target.value)}>
        <option value="all">전체 {fmtNum(stocks.length)}</option>
        <option value="held">미확인 보유 주식 {fmtNum(unresolved.length)}</option>
        <option value="missing">티커 없음 · 미연결 주식 {fmtNum(missing.length)}</option>
        <option value="linked">대표 종목에 연결됨 {fmtNum(linked.length)}</option>
        <option value="ticker">티커 있음 {fmtNum(parents.length)}</option>
      </select>
      <button type="button" className="button sm" disabled={busy} onClick={() => {
        if (dirty && !window.confirm('저장하지 않은 변경사항을 버리고 새로고침할까요?')) return
        open(null)
        setRevision(current => current + 1)
      }}>목록 새로고침</button>
    </div>
    {active && !edit && <StockRecheck key={revision} byId={byId} disabled={busy || !!listError}
      onLink={(stock, target) => open({ stock, mode: target ? 'parent' : 'ticker' }, target?.id.toString())}
      onBusy={saving => setPending(saving ? 'save' : null)}
      onApplied={async count => {
        setMessage(`재검사에서 선택한 ${count}개 원본을 반영했습니다.`)
        setRevision(current => current + 1)
        await onSaved()
      }} />}
    {edit && <form key={`${edit.stock.id}-${edit.mode}`} className="ticker-editor" onSubmit={submit}>
      <strong>{edit.stock.name} · 종목 ID {edit.stock.id}{edit.stock.symbol && ` · ${edit.stock.symbol}`}</strong>
      <StockPositions stock={edit.stock} busy={busy} onSplit={account => void split(edit.stock, account)} />
      {edit.mode === 'parent' ? <>
        <p className="card-sub">계좌별 잔고는 유지하며 기본으로 대표의 표시명·티커·배분을 적용합니다. 해제하면 원본은 원래 분류로 돌아갑니다.</p>
        <div className="ticker-tools">
          <label htmlFor="managed-parent">대표 종목</label>
          <select id="managed-parent" className="cell-select" autoFocus value={draft} onChange={event => change(event.target.value)} disabled={busy}>
            <option value="">{edit.stock.parent_id != null ? '연결 해제' : '티커가 있는 종목 선택'}</option>
            {parents.map(s => <option value={s.id} key={s.id}>{s.symbol} · {label(s)} · ID {s.id}</option>)}
          </select>
        </div>
        {selectedParent && <LinkSettings source={edit.stock} target={selectedParent} busy={busy}
          linked={linked.filter(s => s.parent_id === selectedParent.id && s.id !== edit.stock.id)}
          choices={choices} onChange={setChoices} />}
        {!parents.length && <p className="card-sub">같은 종목이 없다면 이 원본에 티커를 등록하세요.</p>}
      </> : edit.mode === 'name' ? <>
        <p className="card-sub">표시명은 내 원장에 저장됩니다. 입력란을 비우면 가져오기에 쓰는 원본명을 표시합니다.</p>
        <div className="ticker-tools">
          <label htmlFor="managed-name">한글 표시명</label>
          <input id="managed-name" className="cell-input" maxLength={255} autoFocus disabled={busy}
            placeholder={edit.stock.name} value={draft} onChange={event => change(event.target.value)} />
          {edit.stock.display_name && <button type="button" className="button sm" disabled={busy} onClick={() => change('')}>원본명 사용</button>}
        </div>
      </> : <>
        <StockLookup stock={edit.stock} busy={busy} onSelect={result => {
          const target = parents.find(s => (s.symbol_key ?? s.symbol) === result.symbol)
          if (!edit.stock.symbol && target) open({ stock: edit.stock, mode: 'parent' }, String(target.id))
          else change(result.symbol)
        }} />
        <div className="ticker-tools">
          <label htmlFor="managed-ticker">티커</label>
          <input id="managed-ticker" className="cell-input code-input" autoComplete="off" autoCapitalize="characters"
            spellCheck={false} autoFocus maxLength={24} value={draft} disabled={busy} onChange={event => change(event.target.value)} />
        </div>
        {quote && <p className="card-sub" role="status">
          <strong>{quote.name} ({quote.symbol})</strong> · {[quote.exchange, `${fmtNum(quote.price)} ${quote.currency ?? ''}`.trim()].filter(Boolean).join(' · ')}
        </p>}
        {duplicate && <p className="card-sub">
          이 티커는 {label(duplicate)}에 등록되어 있습니다.{' '}
          {!edit.stock.symbol && <button type="button" className="button sm" disabled={busy}
            onClick={() => open({ stock: edit.stock, mode: 'parent' }, String(duplicate.id))}>대표 종목으로 선택</button>}
        </p>}
      </>}
      {edit.mode !== 'name' && value && (systemAdmin && (selectedParent || (quote && !duplicate)) ?
        <div className="ticker-tools">
          <label htmlFor="share-broker">원본명 공유 범위</label>
          <select id="share-broker" className="cell-select" disabled={busy} value={shareBroker == null ? 'private' : `share:${shareBroker}`}
            onChange={e => setShareBroker(e.target.value === 'private' ? null : e.target.value.slice(6))}>
            <option value="private">내 원장만</option>
            {[...new Set(edit.stock.positions.map(p => p.company))].map(company => company &&
              <option key={company} value={`share:${company}`}>증권사별 · {company}</option>)}
            <option value="share:">공통 · 모든 증권사</option>
          </select>
          <span className="meta">기존 공유를 중지하려면 별칭 탭에서 삭제하세요.</span>
        </div> : <p className="card-sub">이 원본명의 연결 정보는 내 원장에만 저장됩니다.</p>)}
      {children && children.length > 0 && <p className="card-sub">함께 변경되는 원본 {fmtNum(children.length)}건 · {children.map(s => s.name).join(', ')}</p>}
      <div className="ticker-tools">
        <button type="submit" className="button primary" disabled={busy || !dirty || (checking && !value) || !!duplicate || (copy && !choices.reason.trim())}>
          {pending === 'check' ? '조회 중…' : pending === 'save' ? '저장 중…' : checking ? '네이버 시세 확인'
            : edit.mode === 'ticker' ? '티커 저장' : edit.mode === 'name' ? '표시명 저장'
              : edit.stock.parent_id != null && !value ? '연결 해제' : '연결 저장'}
        </button>
        <button type="button" className="button" disabled={busy} onClick={() => open(null)}>취소</button>
      </div>
    </form>}
    {error && <p className="error-banner" role="alert">{error}</p>}
    {message && <p className="notice-banner" role="status">{message}</p>}
    {loading && <p className="muted" role="status">종목을 불러오는 중…</p>}
    {listError && <p className="error-banner" role="alert">{listError}</p>}
    {rows.length > 0 ? <div className="table-wrap"><table className="data ticker-table">
      <thead><tr><th scope="col">등록 원본</th><th scope="col">자산군</th><th scope="col">표시명 · 티커</th><th scope="col">설정</th></tr></thead>
      <tbody>{rows.map(stock => {
        const parent = stock.parent_id != null ? byId.get(stock.parent_id) : undefined
        const effective = parent ?? stock
        const action = (mode: Mode, text: string) => <button type="button" className="button sm"
          disabled={busy || (edit?.stock.id === stock.id && edit.mode === mode)}
          aria-label={`${stock.name} ${text}`} onClick={() => begin(stock, mode)}>{text}</button>
        return <tr key={stock.id}>
          <td className="name-cell"><span className="name">{stock.name}</span><small>종목 ID {stock.id}</small>
            {stock.positions.map((p, i) => <small key={i}>{p.company ?? '계좌 미지정'} {p.account_number} {p.quantity != null && `· ${fmtNum(p.quantity, 8)}주`}</small>)}</td>
          <td>{names.get(effective.asset_class) ?? effective.asset_class}</td>
          <td className="name-cell">{effective.symbol ? <>
            <span className="name">{label(effective) !== stock.name && `${label(effective)} · `}{effective.symbol}</span>
            {parent && <small>대표 종목 ID {parent.id}에 연결됨</small>}
          </> : <span className="muted">티커 없음</span>}</td>
          <td><div className="ticker-actions">
            {stock.symbol ? action('name', '표시명 수정') : stock.asset_class === 'equity' ? action('parent', parent ? '연결 변경' : '대표 종목 연결') : '—'}
            {stock.asset_class === 'equity' && !parent && action('ticker', stock.symbol ? '티커 수정' : '티커 등록')}
          </div></td>
        </tr>
      })}</tbody>
    </table></div> : !loading && !listError && <p className="empty">{stocks.length ? '조건에 맞는 종목이 없습니다.' : '등록된 종목이 없습니다.'}</p>}
  </>
}
