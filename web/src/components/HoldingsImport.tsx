import { useRef, useState } from 'react'
import { portfolioFetch } from '../api'
import { fmtMoney, fmtNum } from '../format'
import { Card } from './Cards'

type Change = {
  action: 'insert' | 'update' | 'delete'
  name: string
  file_symbol: string | null
  matched_name: string | null
  symbol: string | null
  currency: string
  quantity: number | null
  market_value: number
  previous_quantity: number | null
  previous_value: number | null
  reason: string
  conflict: string | null
  duplicate: boolean
}
type Account = {
  company: string
  account_number: string
  total: number
  inserted: number
  updated: number
  deleted: number
  changes: Change[]
  duplicate_groups: Array<{
    stock_id: number
    name: string
    symbol: string | null
    currency: string
    rows: number
    quantity: number | null
    market_value: number
  }>
}
type ImportResult = {
  preview_id?: string
  broker_format: string
  accounts: Account[]
  unresolved_stocks: string[]
  warnings: string[]
}
type Pending = {
  file: File
  rates?: Record<string, number>
  currencies?: string[]
  preview?: ImportResult
}

const reasons: Record<string, string> = {
  broker_code: '증권사 코드', file_code: '파일 코드', manual: '직접 확인', account: '계좌별 기록',
  conflict: '충돌 보류', alias: '공유 별칭', needs_link: '대표 연결 필요', asset: '기타 자산',
  name: '종목명 일치', original: '기존 원본', rule: '종목 규칙', unresolved: '티커 미확인',
  unlink: '해제 유지', absent: '파일에 없음',
}
const actions = { insert: '신규', update: '갱신', delete: '잔고 삭제' }
const summary = (a: Account) =>
  `${a.company} ${a.account_number} · ${a.total}행 (신규 ${a.inserted}, 갱신 ${a.updated}, 삭제 ${a.deleted})`

function Balance({ row, before }: { row: Change; before?: boolean }) {
  const qty = before ? row.previous_quantity : row.quantity
  const amount = before ? row.previous_value : row.action === 'delete' ? null : row.market_value
  return <td className="num" data-label={before ? '이전' : '적용 후'}>
    {amount === null ? '—' : fmtMoney(amount, row.currency)}
    {qty !== null && <div className="meta">수량 {fmtNum(qty, 8)}</div>}
  </td>
}

function Preview({ data, busy, onApply, onCancel }: {
  data: ImportResult; busy: boolean; onApply: () => void; onCancel: () => void
}) {
  const [confirmed, setConfirmed] = useState(false)
  const risk = data.accounts.some(a => a.deleted > 0 || a.changes.some(c => c.conflict || c.duplicate))
  return (
    <section className="ticker-editor import-preview" aria-label="가져오기 미리보기">
      <strong>가져오기 미리보기</strong>
      <div className="card-sub">파일에 포함된 계좌의 잔고를 교체합니다. 파일에서 빠진 잔고는 삭제됩니다. 종목 설정은 유지됩니다.</div>
      {data.warnings.map((w, i) => <div key={i} className="notice-banner">{w}</div>)}
      {data.accounts.map(a => (
        <div key={summary(a)}>
          <strong>{summary(a)}</strong>
          {a.duplicate_groups.map(group => <div className="card-sub" key={group.stock_id + group.currency}>
            {group.name} {group.symbol} · {fmtNum(group.rows)}행 합계 · {fmtMoney(group.market_value, group.currency)}
            {group.quantity == null ? ' · 총수량 미확인' : <> · 수량 {fmtNum(group.quantity, 8)}</>}
          </div>)}
          <div className="table-wrap">
            <table className="data review-table" aria-label={summary(a)}>
              <thead><tr><th>변경</th><th>원본</th><th>연결 종목</th><th className="num">이전</th><th className="num">적용 후</th><th>판단 근거</th></tr></thead>
              <tbody>{a.changes.map((c, i) => (
                <tr key={i}>
                  <td data-label="변경">{actions[c.action]}{c.duplicate && <div>중복 확인</div>}</td>
                  <td data-label="원본">{c.name}<div className="meta">{c.file_symbol}</div></td>
                  <td data-label="연결 종목">{c.matched_name ?? '—'}<div className="meta">{c.symbol}</div></td>
                  <Balance row={c} before /><Balance row={c} />
                  <td data-label="판단 근거">{reasons[c.reason] ?? c.reason}{c.conflict && <div className="meta">{c.conflict}</div>}</td>
                </tr>
              ))}</tbody>
            </table>
          </div>
        </div>
      ))}
      {data.unresolved_stocks.length > 0 && <div className="card-sub">티커 미확인 종목은 원본명으로 보관합니다. {data.unresolved_stocks.join(', ')}</div>}
      {risk && <label><input type="checkbox" checked={confirmed} disabled={busy} onChange={e => setConfirmed(e.target.checked)} /> 중복·충돌 또는 삭제 예정 잔고를 확인했습니다.</label>}
      <div className="ticker-tools">
        <button type="button" className="button primary" disabled={busy || (risk && !confirmed)} onClick={onApply}>잔고 반영</button>
        <button type="button" className="button" disabled={busy} onClick={onCancel}>취소</button>
      </div>
    </section>
  )
}

export function HoldingsImport({ onSaved, onManageStocks }: { onSaved: () => Promise<void>; onManageStocks?: () => void }) {
  const [status, setStatus] = useState<string | null>(null)
  const [unresolved, setUnresolved] = useState<string[]>([])
  const [busy, setBusy] = useState(false)
  const [pending, setPending] = useState<Pending | null>(null)
  const fileInput = useRef<HTMLInputElement>(null)

  function cancel() {
    setPending(null)
    setStatus(null)
  }

  async function submit({ file, rates, preview }: Pending) {
    setBusy(true)
    setStatus(null)
    setUnresolved([])
    try {
      const form = new FormData()
      form.append('file', file)
      form.append('dry_run', preview ? 'false' : 'true')
      if (rates) form.append('fx_rates', JSON.stringify(rates))
      if (preview?.preview_id) form.append('preview_id', preview.preview_id)
      const res = await portfolioFetch('/api/import-xlsx', { method: 'POST', body: form })
      if (res.status === 422 && res.headers.get('Content-Type')?.includes('application/json')) {
        const error = await res.json() as { missing_fx_rates: string[]; message: string }
        setPending({ file, rates, currencies: error.missing_fx_rates })
        setStatus(error.message)
        return
      }
      if (!res.ok) {
        if (preview) setPending({ file, rates })
        throw new Error((await res.text()) || `서버 오류 (${res.status})`)
      }
      const data = await res.json() as ImportResult
      if (!preview) {
        if (!data.preview_id) throw new Error('서버가 미리보기 확인 번호를 보내지 않았습니다.')
        setPending({ file, rates, preview: data })
        return
      }
      setPending(null)
      setUnresolved(data.unresolved_stocks)
      setStatus(`[${data.broker_format}] 가져오기 완료 · ${data.accounts.map(summary).join(' · ')}`)
      await onSaved()
    } catch (err) {
      setStatus(`오류 · ${err instanceof Error ? err.message : String(err)}`)
    } finally {
      setBusy(false)
    }
  }

  function retry(e: React.FormEvent<HTMLFormElement>) {
    e.preventDefault()
    if (!pending?.currencies || busy) return
    const values = new FormData(e.currentTarget)
    const rates = Object.fromEntries(pending.currencies.map(code => [code, Number(values.get(code))]))
    if (Object.values(rates).some(rate => !Number.isFinite(rate) || rate <= 0)) {
      setStatus('오류 · 환율은 0보다 커야 합니다.')
      return
    }
    void submit({ file: pending.file, rates: { ...pending.rates, ...rates } })
  }

  return (
    <Card title="내 계좌 엑셀 가져오기" sub="KB증권은 XLSX·CSV, 미래에셋증권은 XLS 형식을 지원합니다. 미리보기에서 확인한 뒤 잔고를 반영하세요.">
      <input ref={fileInput} type="file" accept=".xlsx,.xls,.csv" hidden onChange={e => {
        const file = e.currentTarget.files?.[0]
        if (!file) return
        e.currentTarget.value = ''
        cancel()
        void submit({ file })
      }} />
      <div className="ticker-tools">
        <button type="button" className="button primary" onClick={() => fileInput.current?.click()} disabled={busy}>
          {busy ? '처리 중…' : '엑셀 파일 선택'}
        </button>
        {pending && <span className="meta">{pending.file.name}</span>}
      </div>
      {status && <div role={status.startsWith('오류') ? 'alert' : 'status'} className={status.startsWith('오류') ? 'error-banner' : 'meta'}>{status}</div>}
      {unresolved.length > 0 && (
        <div className="notice-banner" role="status">
          티커를 확인하지 못한 주식을 원본명으로 보관했습니다. {unresolved.join(', ')}
          {onManageStocks && <button type="button" className="button sm" onClick={onManageStocks}>종목 관리 열기</button>}
        </div>
      )}
      {pending?.currencies ? (
        <form className="filters import-fx-rates" onSubmit={retry}>
          {pending.currencies.map(code => (
            <label key={code}>
              {code} 1단위당 원화 환율
              <input name={code} type="number" step="any" required disabled={busy} />
            </label>
          ))}
          <button className="button" type="submit" disabled={busy}>환율 입력 후 미리보기</button>
          <button className="button" type="button" disabled={busy} onClick={cancel}>취소</button>
        </form>
      ) : pending?.preview ? (
        <Preview data={pending.preview} busy={busy} onApply={() => void submit(pending)} onCancel={cancel} />
      ) : pending && (
        <div className="ticker-tools">
          <button className="button" type="button" disabled={busy} onClick={() => void submit(pending)}>다시 미리보기</button>
          <button className="button" type="button" disabled={busy} onClick={cancel}>취소</button>
        </div>
      )}
    </Card>
  )
}
