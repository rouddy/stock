import { useEffect, useMemo, useState, type FormEvent } from 'react'
import { api, type StockAlias, type StockCatalog, type StockMaster } from '../api'
import { fmtNum } from '../format'

type Edit =
  | { kind: 'master'; original: StockMaster; value: StockMaster; create?: boolean }
  | { kind: 'alias'; original: StockAlias; value: StockAlias; create?: boolean }

const PAGE_SIZE = 50
const sources: Record<string, string> = { admin: '관리자', broker: '증권사 API', naver: '네이버 시세', migration: '이관', private: '직접 입력', file: '가져오기' }

function describe(row: StockMaster | StockAlias) {
  return 'alias_name' in row
    ? `${row.broker.trim() || '공통'} · ${row.alias_name.trim()} → ${row.symbol}`
    : `${row.name.trim()} · ${row.symbol.trim()} · ${row.exchange?.trim() || '거래소 미지정'}`
}

function deletionBlock(row: StockMaster, count: number) {
  if (row.in_use) return '원장에서 사용 중입니다'
  if (count) return '연결된 별칭을 먼저 변경하거나 삭제하세요'
  return ''
}

function changed(edit: Edit) {
  if (edit.kind === 'master') {
    const { original, value } = edit
    return original.name !== value.name.trim() || original.symbol !== value.symbol.trim()
      || (original.exchange ?? '') !== (value.exchange ?? '').trim()
  }
  const { original, value } = edit
  return original.alias_name !== value.alias_name.trim() || original.broker !== value.broker.trim()
    || original.stock_master_id !== value.stock_master_id
}

export function StockCatalogEditor({ tab, active, initialMasterId, onShowAliases, onDirtyChange, onBusyChange, onSaved }: {
  tab: 'masters' | 'aliases'
  active: boolean
  initialMasterId?: number
  onShowAliases: (id: number) => void
  onDirtyChange: (dirty: boolean) => void
  onBusyChange: (busy: boolean) => void
  onSaved: () => Promise<void>
}) {
  const [catalog, setCatalog] = useState<StockCatalog>({ masters: [], aliases: [], events: [], listings: [], usage: {} })
  const [masterId, setMasterId] = useState(initialMasterId)
  const [search, setSearch] = useState('')
  const [filter, setFilter] = useState('all')
  const [limit, setLimit] = useState(PAGE_SIZE)
  const [edit, setEdit] = useState<Edit | null>(null)
  const [saving, setSaving] = useState(false)
  const [loading, setLoading] = useState(true)
  const [revision, setRevision] = useState(0)
  const [listError, setListError] = useState('')
  const [error, setError] = useState('')
  const [message, setMessage] = useState('')
  const dirty = edit !== null && changed(edit)
  const busy = saving || loading

  useEffect(() => {
    onDirtyChange(dirty)
    return () => onDirtyChange(false)
  }, [dirty, onDirtyChange])

  useEffect(() => {
    onBusyChange(saving)
    return () => onBusyChange(false)
  }, [saving, onBusyChange])

  useEffect(() => {
    if (!active) return
    const controller = new AbortController()
    const { signal } = controller
    setLoading(true)
    setListError('')
    void api.stockCatalog(signal).then(data => {
      if (!signal.aborted) setCatalog(data)
    }).catch(err => {
      if (!signal.aborted) setListError(err instanceof Error ? err.message : '공통 종목을 불러오지 못했습니다')
    }).finally(() => {
      if (!signal.aborted) setLoading(false)
    })
    return () => controller.abort()
  }, [active, revision])

  const masters = tab === 'masters'
  const byId = useMemo(() => new Map(catalog.masters.map(row => [row.id, row])), [catalog.masters])
  const activeListings = useMemo(() => new Map(catalog.listings.filter(l => !l.valid_to).map(l => [l.stock_master_id, l])), [catalog.listings])
  const aliasCounts = useMemo(() => {
    const counts = new Map<number, number>()
    for (const { stock_master_id: id } of catalog.aliases) counts.set(id, (counts.get(id) ?? 0) + 1)
    return counts
  }, [catalog.aliases])
  const term = search.trim().toUpperCase()
  const matches = (...fields: (string | number | null | undefined)[]) =>
    fields.some(value => value != null && String(value).toUpperCase().includes(term))
  const rows = masters ? catalog.masters.filter(row =>
    (filter === 'all' || (filter === 'used' && row.in_use) || (filter === 'unused' && !row.in_use)
      || (filter === 'deletable' && !row.in_use && !aliasCounts.has(row.id)))
    && matches(row.name, row.symbol, row.exchange, row.id))
    : catalog.aliases.filter(row =>
      (masterId == null || masterId === row.stock_master_id)
      && (filter === 'all' || (filter === 'common' && !row.broker) || (filter === 'broker' && row.broker)
        || (filter === 'ambiguous' && row.ambiguous))
      && matches(row.broker, row.alias_name, row.symbol, row.stock_master_id, byId.get(row.stock_master_id)?.name))
  const total = masters ? catalog.masters.length : catalog.aliases.length
  const label = masters ? '공통 종목' : '별칭'
  const fieldHint = masters ? '표준명·티커·거래소·ID 검색' : '별칭·증권사·종목명·티커·ID 검색'

  function open(next: Edit | null) {
    setEdit(next)
    setError('')
    setMessage('')
  }

  function begin(row: StockMaster | StockAlias) {
    if (dirty && !window.confirm('저장하지 않은 변경사항을 버리고 다른 항목을 편집할까요?')) return
    open('alias_name' in row
      ? { kind: 'alias', original: row, value: row }
      : { kind: 'master', original: row, value: row })
  }

  function addMaster() {
    const value = { id: 0, name: '', symbol: '', exchange: null, in_use: false }
    open({ kind: 'master', original: value, value, create: true })
  }

  function addAlias() {
    const master = (masterId && byId.get(masterId)) || catalog.masters[0]
    if (!master) return
    const value = { broker: '', alias_name: '', stock_master_id: master.id, symbol: master.symbol, ambiguous: false, affected: 0, source: 'admin' }
    open({ kind: 'alias', original: value, value, create: true })
  }

  function refresh() {
    if (dirty && !window.confirm('저장하지 않은 변경사항을 버리고 새로고침할까요?')) return
    open(null)
    setRevision(n => n + 1)
  }

  async function write(action: () => Promise<void>, feedback: string) {
    setSaving(true)
    setMessage('')
    setError('')
    try {
      await action()
      open(null)
      setMessage(feedback)
      setRevision(n => n + 1)
      await onSaved()
    } catch (err) {
      setError(err instanceof Error ? err.message : '변경사항을 반영하지 못했습니다')
    } finally {
      setSaving(false)
    }
  }

  function submit(event: FormEvent) {
    event.preventDefault()
    if (!edit || !dirty || busy || listError) return
    let impact = masters ? '연결된 모든 원장에 적용됩니다.' : '모든 사용자의 이후 잔고 가져오기에 적용됩니다.'
    if (edit.kind === 'alias' && catalog.aliases.some(row => row.stock_master_id !== edit.value.stock_master_id
      && row.broker.toUpperCase() === edit.value.broker.trim().toUpperCase()
      && row.alias_name.toUpperCase() === edit.value.alias_name.trim().toUpperCase()
      && !(row.stock_master_id === edit.original.stock_master_id && row.broker === edit.original.broker
        && row.alias_name === edit.original.alias_name))) {
      impact += '\n같은 별칭이 여러 종목에 연결되어 자동 연결이 보류됩니다.'
    }
    if (edit.kind === 'master' && edit.create) {
      const reused = catalog.listings.some(l => l.valid_to && l.symbol === edit.value.symbol.trim().toUpperCase())
      const warning = reused ? '이전에 사용한 티커입니다. 과거 종목과 다른 종목으로 등록하면 파일의 같은 코드는 수동 확인이 필요합니다.' : '새 공통 종목을 등록합니다.'
      if (window.confirm(`${warning}\n\n${describe(edit.value)}\n\n새 종목으로 등록할까요?`)) {
        void write(() => api.createMaster(edit.value, reused), '공통 종목을 추가했습니다.')
      }
      return
    }
    if (edit.kind === 'alias' && edit.create) {
      if (window.confirm(`${impact}\n\n${describe(edit.value)}\n\n별칭을 추가할까요? 중지한 연결이면 다시 공유됩니다.`)) {
        void write(() => api.createAlias(edit.value), '별칭을 추가했습니다.')
      }
      return
    }
    if (!window.confirm(`${impact}\n\n변경 전  ${describe(edit.original)}\n변경 후  ${describe(edit.value)}\n\n수정할까요?`)) return
    void write(() => edit.kind === 'master'
      ? api.updateMaster(edit.original, edit.value)
      : api.updateAlias(edit.original, edit.value), `${label} 수정을 저장했습니다.`)
  }

  function remove(row: StockMaster | StockAlias) {
    const impact = 'alias_name' in row ? `기존 원장의 연결은 유지됩니다. 이후 이 별칭의 자동 재등록을 중지합니다. 같은 표기의 관측 기록 ${row.affected}건이 있습니다.`
      : '공통 종목을 삭제하면 되돌릴 수 없습니다.'
    if (!window.confirm(`${impact}\n\n${describe(row)}\n\n삭제할까요?`)) return
    void write(() => 'alias_name' in row ? api.deleteAlias(row) : api.deleteMaster(row), `${describe(row)} 삭제 완료`)
  }

  function actions(row: StockMaster | StockAlias, block = '') {
    return <div className="ticker-actions">
      <button type="button" className="button sm" disabled={busy || edit?.original === row}
        aria-label={`${describe(row)} 수정`} onClick={() => begin(row)}>수정</button>
      <button type="button" className="button sm danger" disabled={busy || !!block || !!edit}
        aria-label={`${describe(row)} 삭제`} title={block || undefined} onClick={() => remove(row)}>삭제</button>
    </div>
  }

  return <>
    <div className="ticker-tools catalog-tools">
      <input type="search" className="cell-input" placeholder={fieldHint} aria-label={fieldHint} value={search}
        onChange={event => { setSearch(event.target.value); setLimit(PAGE_SIZE) }} />
      <select className="cell-select" aria-label={`${label} 필터`} value={filter}
        onChange={event => { setFilter(event.target.value); setLimit(PAGE_SIZE) }}>
        <option value="all">전체 {fmtNum(total)}</option>
        {masters ? <>
          <option value="used">원장 사용 중</option>
          <option value="unused">원장 미사용</option>
          <option value="deletable">삭제 가능</option>
        </> : <>
          <option value="common">공통 별칭</option>
          <option value="broker">증권사별 별칭</option>
          <option value="ambiguous">여러 종목에 연결됨</option>
        </>}
      </select>
      {masters && <button type="button" className="button primary sm" disabled={busy || !!edit || !!listError} onClick={addMaster}>공통 종목 추가</button>}
      {!masters && <button type="button" className="button primary sm" disabled={busy || !!edit || !catalog.masters.length || !!listError} onClick={addAlias}>별칭 추가</button>}
      <button type="button" className="button sm" disabled={busy} onClick={refresh}>목록 새로고침</button>
      {!loading && !listError && <span className="muted" role="status">{fmtNum(rows.length)}건</span>}
    </div>
    {!masters && masterId != null && <div className="ticker-tools">
      <button type="button" className="button sm" onClick={() => { setMasterId(undefined); setLimit(PAGE_SIZE) }}>
        {byId.get(masterId)?.symbol ?? `ID ${masterId}`} · 종목 필터 해제 ×
      </button>
    </div>}
    {edit && <form className="ticker-editor" key={describe(edit.original)} onSubmit={submit}>
      <strong>{edit.create ? `${label} 추가` : `${label} 수정 · ${describe(edit.original)}`}</strong>
      {edit.kind === 'master' ? <>
        <div className="catalog-fields">
          <label>표준명<input className="cell-input" required autoFocus maxLength={255} disabled={busy}
            value={edit.value.name} onChange={event => open({ ...edit, value: { ...edit.value, name: event.target.value } })} /></label>
          <label>티커<input className="cell-input" required autoCapitalize="characters" spellCheck={false}
            maxLength={255} disabled={busy} value={edit.value.symbol}
            onChange={event => open({ ...edit, value: { ...edit.value, symbol: event.target.value.toUpperCase() } })} /></label>
          <label>거래소<input className="cell-input" required={edit.create} maxLength={255} disabled={busy} placeholder={edit.create ? "거래소 필수" : "미지정"}
            value={edit.value.exchange ?? ''} onChange={event => open({ ...edit, value: { ...edit.value, exchange: event.target.value || null } })} /></label>
        </div>
        <p className="card-sub">{edit.create ? '표준명과 거래소를 확인한 상장 종목만 추가하세요.' : '연결된 모든 원장과 별칭이 새 티커를 따릅니다. 변경 전 표기와 상장 이력을 보관합니다.'}</p>
      </> : <>
        <div className="catalog-fields">
          <label>별칭<input className="cell-input" required autoFocus maxLength={255} disabled={busy}
            value={edit.value.alias_name} onChange={event => open({ ...edit, value: { ...edit.value, alias_name: event.target.value } })} /></label>
          <label>증권사<input className="cell-input" placeholder="비우면 공통" maxLength={255} disabled={busy}
            value={edit.value.broker} onChange={event => open({ ...edit, value: { ...edit.value, broker: event.target.value } })} /></label>
          <label>연결할 공통 종목<select className="cell-select" value={edit.value.stock_master_id} disabled={busy}
            onChange={event => {
              const target = byId.get(Number(event.target.value))
              if (target) open({ ...edit, value: { ...edit.value, stock_master_id: target.id, symbol: target.symbol } })
            }}>
            {catalog.masters.map(m => <option key={m.id} value={m.id}>{m.symbol} · {m.name} · ID {m.id}</option>)}
          </select></label>
        </div>
        <p className="card-sub">증권사를 비우면 모든 증권사에 공통으로 적용됩니다. 이미 원장에 저장된 종목 연결은 유지됩니다.</p>
      </>}
      <div className="ticker-tools">
        <button type="submit" className="button primary" disabled={!dirty || busy || !!listError}>{saving ? '저장 중…' : `${label} 저장`}</button>
        <button type="button" className="button" disabled={busy} onClick={() => open(null)}>취소</button>
      </div>
    </form>}
    {error && <p className="error-banner" role="alert">{error}</p>}
    {message && <p className="notice-banner" role="status">{message}</p>}
    {loading && <p className="muted" role="status">{label} 목록을 불러오는 중…</p>}
    {listError && <p className="error-banner" role="alert">{listError}</p>}
    {!listError && rows.length > 0 ? <div className="table-wrap">
      <table className="data ticker-table catalog-table" aria-label={`${label} 목록`}>
        <thead><tr>{(masters ? ['표준명', '티커 · 거래소', '연결 상태', '관리'] : ['별칭', '증권사', '연결된 공통 종목', '관리'])
          .map(text => <th scope="col" key={text}>{text}</th>)}</tr></thead>
        <tbody>{rows.slice(0, limit).map(row => {
          if ('alias_name' in row) return <tr key={JSON.stringify([row.broker, row.alias_name, row.stock_master_id])}>
            <td className="name-cell"><span className="name">{row.alias_name}</span>
              <small>{sources[row.source] ?? row.source} · 같은 표기 관측 {fmtNum(row.affected)}건</small>
              {row.ambiguous && <small className="catalog-warning">여러 종목에 연결됨 · 자동 연결 보류</small>}</td>
            <td>{row.broker || '공통'}</td>
            <td className="name-cell">{row.symbol} · {byId.get(row.stock_master_id)?.name}<small>공통 ID {row.stock_master_id}</small></td>
            <td>{actions(row)}</td>
          </tr>
          const listing = activeListings.get(row.id)
          const count = aliasCounts.get(row.id) ?? 0
          const block = deletionBlock(row, count)
          return <tr key={row.id}>
            <td className="name-cell"><span className="name">{row.name}</span><small>공통 ID {row.id}</small></td>
            <td className="name-cell">{row.symbol}<small>{row.exchange || '거래소 미지정'}</small>
              {listing && <small>{sources[listing.source] ?? listing.source} · {listing.verified ? '확인' : '검증 전'}</small>}</td>
            <td><div className="catalog-links">
              <span>{row.in_use ? `원장 ${fmtNum(catalog.usage[row.id] ?? 0)}개 사용 중` : count ? '원장 미사용' : '삭제 가능'}</span>
              {count > 0 && <button type="button" className="button sm" disabled={busy} aria-label={`${row.symbol} 별칭 보기`}
                onClick={() => onShowAliases(row.id)}>별칭 {fmtNum(count)}건</button>}
            </div></td>
            <td>{actions(row, block)}</td>
          </tr>
        })}</tbody>
      </table>
      {rows.length > limit && <button type="button" className="button sm catalog-more"
        onClick={() => setLimit(value => value + PAGE_SIZE)}>더 보기 · {fmtNum(limit)} / {fmtNum(rows.length)}</button>}
    </div> : !loading && !listError && <p className="empty">{total ? '조건에 맞는 항목이 없습니다.' : '등록된 항목이 없습니다.'}</p>}
    {masters && !!catalog.listings.length && <details>
      <summary>상장 코드·표준명 변경 이력</summary>
      <p className="card-sub">앱에서 확인한 시각(UTC)입니다. 실제 상장일과 다를 수 있습니다. 위 검색어로 예전 티커도 찾을 수 있습니다.</p>
      <div className="table-wrap resolution-results">
        <table className="data">
          <thead><tr><th>종목</th><th>코드 · 시장</th><th>출처</th><th>시작</th><th>종료</th></tr></thead>
          <tbody>{catalog.listings.filter(l => matches(l.name, l.symbol, l.exchange, l.stock_master_id ?? '')).map((l, i) =>
            <tr key={i}><td>{l.name} · {l.stock_master_id == null ? '삭제됨' : `ID ${l.stock_master_id}`}</td>
              <td>{l.symbol} · {l.exchange ?? '미지정'}</td><td>{sources[l.source] ?? l.source}</td>
              <td>{l.valid_from ?? '미상'}</td><td>{l.valid_to ?? '현재'}</td></tr>)}</tbody>
        </table>
      </div>
    </details>}
    {!masters && !!catalog.events.length && <details>
      <summary>최근 공유·중지 이력 {fmtNum(catalog.events.length)}건</summary>
      <p className="card-sub">삭제하면 자동 재등록이 중지됩니다. 같은 종목과 범위로 별칭을 다시 추가하면 공유를 재개합니다.</p>
      <div className="table-wrap resolution-results">
        <table className="data">
          <thead><tr><th>일시 (UTC)</th><th>상태</th><th>증권사</th><th>별칭</th><th>티커</th><th>출처</th></tr></thead>
          <tbody>{catalog.events.map((event, i) => <tr key={i}>
            <td>{event.changed_at}</td><td>{event.action === 'share' ? '공유' : '중지'}</td>
            <td>{event.broker || '공통'}</td><td>{event.alias_name}</td><td>{event.symbol}</td><td>{sources[event.source] ?? event.source}</td>
          </tr>)}</tbody>
        </table>
      </div>
    </details>}
  </>
}
