import { useState } from 'react'
import { api, type ManagedStock, type StockReview } from '../api'
import { fmtNum, fmtSectorAllocations } from '../format'

export function StockRecheck({ byId, disabled, onLink, onBusy, onApplied }: {
  byId: Map<number, ManagedStock>
  disabled: boolean
  onLink: (source: ManagedStock, target?: ManagedStock) => void
  onBusy: (busy: boolean) => void
  onApplied: (count: number) => Promise<void>
}) {
  const [review, setReview] = useState<StockReview | null>(null)
  const [chosen, setChosen] = useState<number[]>([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')

  async function check() {
    setLoading(true)
    setError('')
    setChosen([])
    setReview(null)
    try {
      setReview(await api.recheckStocks())
    } catch (e) {
      setError(e instanceof Error ? e.message : '미확인 종목을 검사하지 못했습니다.')
    } finally {
      setLoading(false)
    }
  }

  async function apply() {
    if (!review || disabled || !chosen.length) return
    onBusy(true)
    setError('')
    try {
      const selections = review.rows.filter(row => chosen.includes(row.id)).map(({ id, revision }) => ({ id, revision }))
      const { applied } = await api.applyRecheck(selections)
      await onApplied(applied.length)
    } catch (e) {
      setError(e instanceof Error ? e.message : '선택한 종목을 적용하지 못했습니다.')
      setReview(null)
    } finally {
      onBusy(false)
    }
  }

  return <>
    <div className="ticker-tools">
      <button type="button" className="button sm" disabled={loading || disabled} onClick={() => void check()}>
        {loading ? '검사 중…' : '미확인 재검사 · 이력'}
      </button>
      {review && <button type="button" className="button sm" disabled={disabled} onClick={() => setReview(null)}>닫기</button>}
    </div>
    {error && <div className="error-banner" role="alert">{error}</div>}
    {review && <section className="ticker-editor" aria-label="미확인 재검사">
      <strong>미확인 보유 주식 {fmtNum(review.rows.length)}건</strong>
      {review.rows.length > 0 && <>
        <p className="card-sub">공유 별칭이 일치한 원본만 선택할 수 있습니다. 기존 대표가 있으면 대표의 섹터·목표·메모를 유지합니다. 원본 설정을 쓰려면 개별 비교를 선택하세요.</p>
        <div className="table-wrap">
          <table className="data review-table">
            <thead><tr><th>선택</th><th>원본 · 계좌</th><th>티커 · 결과</th><th>대표 설정</th><th>개별 확인</th></tr></thead>
            <tbody>{review.rows.map(row => {
              const source = byId.get(row.id)
              const target = row.target_id == null ? undefined : byId.get(row.target_id)
              const stale = !source || source.revision !== row.source_revision ||
                (row.target_id != null && target?.revision !== row.target_revision)
              return <tr key={row.id}>
                <td data-label="선택"><input type="checkbox" disabled={disabled || !row.symbol || stale} checked={chosen.includes(row.id)}
                  aria-label={`${source?.name ?? row.id} 적용`} onChange={e => setChosen(e.target.checked ? [...chosen, row.id] : chosen.filter(id => id !== row.id))} /></td>
                <td data-label="원본 · 계좌" className="name-cell"><span className="name">{source?.name} · ID {row.id}</span>
                  {source?.positions.map((p, i) => <small key={i}>{p.company} {p.account_number} · {p.currency} {p.quantity != null && fmtNum(p.quantity, 8)}</small>)}</td>
                <td data-label="티커 · 결과">{row.symbol && <strong>{row.symbol} </strong>}{stale ? '목록 새로고침 필요' : row.reason}</td>
                <td data-label="대표 설정">{target ? <>{target.display_name ?? target.name} · {fmtSectorAllocations(target.sector_allocations)}
                  <div className="meta">목표 {target.target_weight == null ? '미지정' : `${fmtNum(target.target_weight)}%`} · {target.note ?? '메모 없음'}</div></> : '—'}</td>
                <td data-label="개별 확인"><button type="button" className="button sm" disabled={disabled || stale} onClick={() => source && onLink(source, target)}>
                  {target ? '개별 비교' : '티커 확인'}</button></td>
              </tr>
            })}</tbody>
          </table>
        </div>
        <div><button type="button" className="button primary sm" disabled={disabled || !chosen.length}
          onClick={() => void apply()}>선택한 {chosen.length}건 반영</button></div>
      </>}
      <details>
        <summary>최근 가져오기·정정 이력 {review.history.length}건</summary>
        <div className="table-wrap resolution-results">
          <table className="data">
            <thead><tr><th>일시 (UTC)</th><th>원본</th><th>작업</th><th>내용</th></tr></thead>
            <tbody>{review.history.map((entry, i) => <tr key={i}>
              <td>{entry.changed_at}</td><td>{entry.name} · ID {entry.stock_id}</td><td>{entry.action}</td><td>{entry.detail}</td>
            </tr>)}</tbody>
          </table>
        </div>
      </details>
    </section>}
  </>
}
