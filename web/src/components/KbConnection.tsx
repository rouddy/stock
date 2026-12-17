import { useEffect, useState } from 'react'
import { portfolioFetch } from '../api'

export interface KbConnectionStatus {
  configured: boolean
  verified_at: string | null
}

const url = '/api/integrations/kb'

export function KbConnection({ connection, disabled, onStatus, onDirtyChange }: {
  connection: KbConnectionStatus
  disabled: boolean
  onStatus: (status: KbConnectionStatus) => void
  onDirtyChange: (dirty: boolean) => void
}) {
  const [appKey, setAppKey] = useState('')
  const [secret, setSecret] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const dirty = Boolean(appKey.trim() || secret.trim())
  const canSave = connection.configured ? dirty : Boolean(appKey.trim() && secret.trim())
  const placeholder = connection.configured ? '***********' : undefined

  useEffect(() => {
    onDirtyChange(dirty)
  }, [dirty, onDirtyChange])

  async function request(method: 'POST' | 'DELETE' | 'TEST') {
    setBusy(true)
    setError('')
    try {
      const headers = new Headers()
      if (method === 'POST') headers.set('Content-Type', 'application/json')
      const res = await portfolioFetch(method === 'TEST' ? url + '/test' : url, {
        method: method === 'TEST' ? 'POST' : method, headers, cache: 'no-store',
        body: method === 'POST' ? JSON.stringify({
          app_key: appKey.trim() || undefined,
          app_secret: secret.trim() || undefined,
        }) : undefined,
      })
      if (!res.ok) {
        const message = await res.text()
        throw new Error(message.startsWith('<') ? 'KB 연결 요청에 실패했습니다.' : message)
      }
      const value: KbConnectionStatus = await res.json()
      onStatus(value)
      if (method === 'POST' || method === 'DELETE') {
        setAppKey('')
        setSecret('')
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : '연결 요청에 실패했습니다.')
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="integration-form" onSubmit={e => { e.preventDefault(); void request('POST') }}>
      <div className="integration-fields">
        <label>App Key<input required={!connection.configured} type="password" maxLength={512} autoComplete="off" spellCheck={false} value={appKey} placeholder={placeholder} disabled={disabled || busy} onChange={e => setAppKey(e.target.value)} /></label>
        <label>App Secret<input required={!connection.configured} type="password" maxLength={512} autoComplete="new-password" spellCheck={false} value={secret} placeholder={placeholder} disabled={disabled || busy} onChange={e => setSecret(e.target.value)} /></label>
      </div>
      <div className="kb-actions">
        <button className="button primary" type="submit" disabled={disabled || busy || !canSave}>{busy ? '처리 중…' : connection.configured ? '새 키 확인 및 교체' : '연결 확인 및 저장'}</button>
        {connection.configured && <>
          <button type="button" className="button" disabled={disabled || busy} onClick={() => void request('TEST')}>연결 테스트</button>
          <button type="button" className="button" disabled={disabled || busy} onClick={() => { if (window.confirm('저장된 KB증권 연결을 해제할까요?')) void request('DELETE') }}>연결 해제</button>
        </>}
      </div>
      {connection.verified_at && <p className="muted" role="status">최근 연결 확인 {connection.verified_at} UTC</p>}
      {error && <div className="error-banner" role="alert">{error}</div>}
    </form>
  )
}
