import { useEffect, useState } from 'react'
import { Card } from './Cards'

interface Connection {
  configured: boolean
  verified_at: string | null
}

const url = '/api/integrations/kb'

export function KbConnection({ onDirtyChange }: { onDirtyChange: (dirty: boolean) => void }) {
  const [connection, setConnection] = useState<Connection | null>(null)
  const [appKey, setAppKey] = useState('')
  const [secret, setSecret] = useState('')
  const [serverToken, setServerToken] = useState('')
  const [needsToken, setNeedsToken] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    onDirtyChange(Boolean(appKey || secret))
  }, [appKey, secret, onDirtyChange])

  useEffect(() => {
    const controller = new AbortController()
    void fetch(url, { signal: controller.signal, cache: 'no-store' }).then(async res => {
      if (controller.signal.aborted) return
      if (res.status === 401) { setNeedsToken(true); return }
      if (!res.ok) throw new Error('KB 연결 상태를 조회할 수 없습니다. 로컬 접속 또는 서버 인증 설정을 확인하세요.')
      const value: Connection = await res.json()
      if (!controller.signal.aborted) setConnection(value)
    }).catch(e => { if (!controller.signal.aborted) setError(e.message) })
    return () => controller.abort()
  }, [])

  async function request(method: 'POST' | 'DELETE' | 'GET' | 'TEST') {
    setBusy(true)
    setError('')
    try {
      const headers = new Headers()
      if (serverToken) headers.set('Authorization', 'Bearer ' + serverToken)
      if (method === 'POST') headers.set('Content-Type', 'application/json')
      const res = await fetch(method === 'TEST' ? url + '/test' : url, {
        method: method === 'TEST' ? 'POST' : method, headers, cache: 'no-store',
        body: method === 'POST' ? JSON.stringify({ app_key: appKey.trim(), app_secret: secret.trim() }) : undefined,
      })
      if (res.status === 401) {
        setNeedsToken(true)
        throw new Error('서버 인증 토큰을 확인하세요.')
      }
      if (res.status === 403) throw new Error('로컬 접속 또는 허용된 웹 주소와 서버 인증 설정을 확인하세요.')
      if (!res.ok) {
        const message = await res.text()
        throw new Error(message.startsWith('<') ? 'KB 연결 요청에 실패했습니다.' : message)
      }
      const value: Connection = await res.json()
      setConnection(value)
      if (method === 'POST' || method === 'DELETE') { setAppKey(''); setSecret('') }
    } catch (e) {
      setError(e instanceof Error ? e.message : '연결 요청에 실패했습니다.')
    } finally {
      setBusy(false)
    }
  }

  return (
    <Card title="KB증권 Open API" sub="서버가 KB증권에서 시세·기업정보·계좌 잔고를 조회합니다.">
      <div className="kb-connection">
        <p role="status">
          {connection ? connection.configured ? '연결됨' : '미연결' : needsToken ? '서버 인증 필요' : error ? '상태 확인 실패' : '상태 확인 중…'}
          {connection?.verified_at && <span className="muted"> · 최근 연결 확인 {connection.verified_at} UTC</span>}
        </p>
        {needsToken && <label>서버 인증 토큰
          <input type="password" autoComplete="off" value={serverToken} onChange={e => setServerToken(e.target.value)} />
          <button type="button" className="button" disabled={busy || !serverToken} onClick={() => void request('GET')}>상태 조회</button>
        </label>}
        <form onSubmit={e => { e.preventDefault(); void request('POST') }}>
          <label>App Key<input required type="password" maxLength={512} autoComplete="off" spellCheck={false} value={appKey} onChange={e => setAppKey(e.target.value)} /></label>
          <label>App Secret<input required type="password" maxLength={512} autoComplete="new-password" spellCheck={false} value={secret} onChange={e => setSecret(e.target.value)} /></label>
          <div className="kb-actions">
            <button className="button primary" type="submit" disabled={busy || !appKey.trim() || !secret.trim()}>{busy ? '처리 중…' : connection?.configured ? '새 키 확인 및 교체' : '연결 확인 및 저장'}</button>
            {connection?.configured && <>
              <button type="button" className="button" disabled={busy} onClick={() => void request('TEST')}>연결 테스트</button>
              <button type="button" className="button" disabled={busy} onClick={() => { if (window.confirm('저장된 KB증권 연결을 해제할까요?')) void request('DELETE') }}>연결 해제</button>
            </>}
          </div>
        </form>
        {error && <div className="error-banner" role="alert">{error}</div>}
      </div>
    </Card>
  )
}
