import { useEffect, useRef, useState, type FormEvent } from 'react'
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
  const dialog = useRef<HTMLDialogElement>(null)
  const { user, invitations, members, sent_invitations: sent } = session
  const admin = user.parent_id === null
  const inviteId = invitations[0]?.id

  useEffect(() => {
    if (inviteId && !dialog.current?.open) dialog.current?.showModal()
  }, [inviteId])

  async function act(path: string, method: 'POST' | 'DELETE' = 'POST', body?: object) {
    if (busy) return
    setBusy(true)
    setMessage('')
    setError('')
    try {
      const res = await portfolioFetch('/api/' + path, {
        method,
        ...(body && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
      })
      if (!res.ok) throw new Error(await res.text())
      if (body) {
        setMessage(`${email} 계정에 초대를 등록했습니다. 초대는 7일간 유효합니다.`)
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
    void act('family/invitations', 'POST', { email })
  }

  function changeMembership(path: string, prompt: string, method: 'POST' | 'DELETE' = 'POST') {
    if (window.confirm(prompt) && confirmLeave()) void act(path, method)
  }

  return <div className="account-menu">
    <button className="account-trigger" type="button" aria-haspopup="dialog" onClick={() => dialog.current?.showModal()}>
      {user.email} · 가족 관리{invitations.length > 0 && <strong> 초대 {invitations.length}건</strong>}
    </button>
    <dialog ref={dialog} className="account-panel" aria-labelledby="family-title">
      <header>
        <h2 id="family-title">가족 관리</h2>
        <button type="button" className="button sm" onClick={() => dialog.current?.close()}>닫기</button>
      </header>
      {invitations.map(i => <section className="family-invitation" key={i.id}>
        <p><strong>{i.from}</strong>님이 초대했습니다. 수락하면 가족이 내 계좌와 잔고를 보고, 허용한 MCP 연결에서 가족 합계를 조회할 수 있습니다. 투자 전략은 각자 관리합니다.</p>
        <div className="family-actions">
          <button type="button" className="button primary" disabled={busy} onClick={() => {
            if (confirmLeave()) void act(`family/invitations/${i.id}/accept`)
          }}>초대 수락</button>
          <button type="button" className="button" disabled={busy}
            onClick={() => void act(`family/invitations/${i.id}`, 'DELETE')}>거절</button>
        </div>
      </section>)}
      <ul aria-label="가족 구성원">
        {members.map(m => <li key={m.id}>
          <div>
            <strong>{m.email}</strong>
            <small>{m.parent_id === null ? '관리자' : '구성원'}{user.id === m.id && ' · 나'}</small>
          </div>
          {admin && user.id !== m.id && <div className="family-actions">
            <button className="button sm" disabled={busy} onClick={() => changeMembership(`family/transfer/${m.id}`,
              `${m.email}님에게 관리 권한을 이전할까요? 나는 구성원이 되고 대기 중인 초대는 취소됩니다.`)}>관리자 이전</button>
            <button className="button sm danger" disabled={busy} onClick={() => changeMembership(`family/members/${m.id}`,
              `${m.email}님과의 가족 공유를 해제할까요? 각자의 계좌와 투자 전략은 유지됩니다.`, 'DELETE')}>해제</button>
          </div>}
        </li>)}
      </ul>
      {admin && <form className="invite-form" onSubmit={invite}>
        <label>초대할 Google 계정<input type="email" required value={email}
          maxLength={254} onChange={e => setEmail(e.target.value)} placeholder="name@example.com" /></label>
        <button className="button" disabled={busy}>가족 초대</button>
      </form>}
      {sent.length > 0 && <ul aria-label="보낸 초대">
        {sent.map(i => <li key={i.id}><div>{i.email}<small>수락 대기 중</small></div>
          <button className="button sm" disabled={busy} onClick={() => void act(`family/invitations/${i.id}`, 'DELETE')}>초대 취소</button>
        </li>)}
      </ul>}
      {admin && members.length > 1 && <p className="card-sub">관리자가 가족을 탈퇴하려면 먼저 다른 구성원에게 관리 권한을 이전하세요.</p>}
      {message && <p role="status">{message}</p>}
      {error && <p className="error-banner" role="alert">{error}</p>}
      <footer>
        <button type="button" className="button" disabled={busy} onClick={() => {
          if (confirmLeave()) void act('auth/logout')
        }}>로그아웃</button>
        {!admin && <button type="button" className="button danger" disabled={busy}
          onClick={() => changeMembership('family/leave', '가족을 탈퇴하고 계좌와 보유 잔고 공유를 종료할까요? 내 계좌와 투자 전략은 유지됩니다.')}>가족 탈퇴</button>}
      </footer>
    </dialog>
  </div>
}
