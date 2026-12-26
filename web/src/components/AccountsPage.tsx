import { useState, type FormEvent } from 'react'
import { api, type AccountCreatePayload, type AccountView, type PortfolioView } from '../api'
import { fmtDateTimeKst, fmtKrw, fmtNum, fmtPct } from '../format'
import { Card } from './Cards'

const ACCOUNT_TYPES: Record<AccountCreatePayload['account_type'], string> = {
  general: '종합',
  isa: 'ISA',
  pension_savings: '연금저축',
  cma: 'CMA',
  gold: '금거래',
}

export function AccountsPage({ accounts, unassignedValue, view, onSaved, onDirtyChange }: {
  accounts: AccountView[]
  unassignedValue: number
  view: PortfolioView
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
}) {
  const [companyFilter, setCompanyFilter] = useState('')
  const [showForm, setShowForm] = useState(false)
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  const companies = [...new Set(accounts.map((account) => account.company))].sort((a, b) => a.localeCompare(b, 'ko'))
  const company = companies.includes(companyFilter) ? companyFilter : ''
  const rows = company ? accounts.filter((account) => account.company === company) : accounts
  const showOwner = accounts.some((account) => account.portfolioOwner != null)

  async function addAccount(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (busy) return
    const form = new FormData(event.currentTarget)
    const company = String(form.get('company')).trim()
    const accountNumber = String(form.get('account_number')).trim()
    const accountType = form.get('account_type') as AccountCreatePayload['account_type']
    setMessage('')
    if (!company || !/[A-Za-z0-9]/.test(accountNumber)) {
      setError('증권회사와 영문 또는 숫자가 포함된 계좌번호를 입력하세요.')
      return
    }

    setBusy(true)
    setError('')
    try {
      await api.createAccount({ company, account_number: accountNumber, account_type: accountType })
      setShowForm(false)
      onDirtyChange(false)
      setCompanyFilter('')
      setMessage('계좌를 추가했습니다.')
      await onSaved()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  async function deleteAccount(account: AccountView) {
    if (busy) return
    const prompt = `${account.company} ${account.accountNumber} 계좌를 삭제할까요?`
    const warning = account.holdingCount > 0
      ? `\n\n이 계좌의 보유 잔고 ${fmtNum(account.holdingCount)}건도 함께 삭제됩니다.`
      : ''
    if (!window.confirm(prompt + warning)) return
    setBusy(true)
    setMessage('')
    setError('')
    try {
      await api.deleteAccount(account.id)
      setMessage('계좌를 삭제했습니다.')
      await onSaved()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Card title="계좌 목록" sub={view === 'combined' ? '내 계좌만 등록하거나 삭제할 수 있습니다.' : undefined} actions={!showForm && (
      <button type="button" className="button primary" disabled={busy} onClick={() => setShowForm(true)}>계좌 추가</button>
    )}>
      {showForm && (
        <form className="filters account-form" aria-label="새 계좌" onSubmit={addAccount}
          onChange={event => {
            const form = new FormData(event.currentTarget)
            onDirtyChange(!!form.get('company') || !!form.get('account_number') || form.get('account_type') !== 'general')
          }}>
          <label>증권회사
            <input name="company" list="account-companies" required disabled={busy} autoFocus />
            <datalist id="account-companies">
              {companies.map((name) => <option key={name} value={name} />)}
            </datalist>
          </label>
          <label>계좌번호<input name="account_number" required disabled={busy} /></label>
          <label>계좌 종류
            <select name="account_type" disabled={busy}>
              {Object.entries(ACCOUNT_TYPES).map(([code, label]) => <option key={code} value={code}>{label}</option>)}
            </select>
          </label>
          <button type="submit" className="button primary" disabled={busy}>{busy ? '저장 중…' : '추가'}</button>
          <button type="button" className="button" disabled={busy} onClick={() => { setShowForm(false); onDirtyChange(false); setError('') }}>취소</button>
        </form>
      )}
      {error && <p className="error-banner" role="alert">{error}</p>}
      {message && <p className="meta" role="status">{message}</p>}
      {accounts.length === 0 ? <p className="empty">등록된 계좌가 없습니다.</p> : (
        <>
          <div className="filters account-filters">
            <select aria-label="증권회사 필터" value={company} onChange={(event) => setCompanyFilter(event.target.value)}>
              <option value="">전체 증권회사</option>
              {companies.map((name) => <option key={name}>{name}</option>)}
            </select>
            <span className="muted">{fmtNum(rows.length)}개 계좌</span>
          </div>
          <div className="table-wrap">
            <table className="data">
              <thead>
                <tr>
                  <th scope="col">증권회사</th>
                  <th scope="col">계좌번호</th>
                  <th scope="col">계좌 종류</th>
                  {showOwner && <th scope="col">소유자</th>}
                  <th scope="col" className="num">보유 건수</th>
                  <th scope="col" className="num">원화 평가액</th>
                  <th scope="col" className="num">포트폴리오 비중</th>
                  <th scope="col">마지막 동기화</th>
                  <th scope="col">관리</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((account) => (
                  <tr key={account.id}>
                    <td className="nowrap strong">{account.company}</td>
                    <td className="nowrap">{account.accountNumber}</td>
                    <td className="nowrap">{account.accountTypeName}</td>
                    {showOwner && <td>{account.portfolioOwner ?? '—'}</td>}
                    <td className="num">{account.holdingCount > 0 ? (
                      <a className="text-link" href={`#holdings?view=${view}&account=${account.id}`} aria-label={`${account.company} ${account.accountNumber} 보유 종목 ${fmtNum(account.holdingCount)}건`}>
                        {fmtNum(account.holdingCount)}건
                      </a>
                    ) : '0건'}</td>
                    <td className="num strong">{fmtKrw(account.value)}</td>
                    <td className="num">{fmtPct(account.weight)}</td>
                    <td className="nowrap">{account.lastSyncedAt ? (
                      <time dateTime={account.lastSyncedAt}>{fmtDateTimeKst(account.lastSyncedAt)}</time>
                    ) : '—'}</td>
                    <td className="nowrap">{account.id < 0 ? <span className="muted">조회만</span> : (
                      <button type="button" className="button sm danger" aria-label={`${account.company} ${account.accountNumber} 계좌 삭제`} disabled={busy}
                        onClick={() => void deleteAccount(account)}>삭제</button>
                    )}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      {!company && unassignedValue !== 0 && (
        <p className="footnote"><a className="text-link" href={`#holdings?view=${view}&account=none`}>계좌 미지정</a> {fmtKrw(unassignedValue)}</p>
      )}
    </Card>
  )
}
