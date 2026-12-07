import { useState, type FormEvent } from 'react'
import { portfolioFetch, type FamilySession } from '../api'

export function AccountMenu({ session, refresh, confirmLeave }: {
  session: FamilySession
  refresh: () => Promise<void>
  confirmLeave: () => boolean
}) {
  const [email, setEmail] = useState('')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  const { user, invitations, members } = session

  async function act(url: string, body?: object) {
    setBusy(true)
    setMessage('')
    setError('')
    try {
      const res = await portfolioFetch(url, {
        method: 'POST',
        ...(body && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
      })
      if (!res.ok) throw new Error(await res.text())
      if (body) {
        setMessage(`${email} 계정에 초대를 등록했습니다. 상대방이 같은 주소로 로그인하면 수락할 수 있습니다.`)
        setEmail('')
      }
      await refresh()
    } catch (e) {
      setError(e instanceof Error ? e.message : '요청을 처리할 수 없습니다.')
    } finally {
      setBusy(false)
    }
  }
  function invite(e: FormEvent) {
    e.preventDefault()
    void act('/api/family/invitations', { email })
  }

  return <section className="account-menu">
    <details open={invitations.length > 0 || undefined}>
      <summary>{user.email} · 가족 관리{invitations.length > 0 && ` (초대 ${invitations.length}건)`}</summary>
      <div className="account-panel">
        <div><strong>가족 구성원</strong>
          <ul>{members.map(m => <li key={m.id}>{m.email} · {m.parent_id ? '자녀' : '부모'}</li>)}</ul>
        </div>
        {user.parent_id === null && <form className="invite-form" onSubmit={invite}>
          <label>초대할 Google 계정<input type="email" required value={email}
            maxLength={254} onChange={e => setEmail(e.target.value)} placeholder="name@example.com" /></label>
          <button className="button" disabled={busy}>가족 초대</button>
        </form>}
        {invitations.map(i => <div key={i.id}>
          <p><strong>{i.from}</strong>님이 초대했습니다. 수락하면 가족 구성원이 통합 화면에서 내 계좌와 보유 잔고를 볼 수 있습니다.</p>
          <button className="button" disabled={busy} onClick={() => {
            if (confirmLeave()) void act(`/api/family/invitations/${i.id}/accept`)
          }}>초대 수락</button>
        </div>)}
        {message && <p role="status">{message}</p>}
        {error && <p className="error-banner" role="alert">{error}</p>}
        <button type="button" className="button" disabled={busy} onClick={() => {
          if (confirmLeave()) void act('/api/auth/logout')
        }}>로그아웃</button>
      </div>
    </details>
  </section>
}
