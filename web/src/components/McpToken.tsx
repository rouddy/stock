import { useEffect, useState } from 'react'
import { portfolioFetch } from '../api'
import { Card } from './Cards'

interface TokenStatus {
  created_at: string | null
  family_read: boolean
}

const url = '/api/auth/mcp-token'

export function McpToken() {
  const [status, setStatus] = useState<TokenStatus | null>(null)
  const [allowFamily, setAllowFamily] = useState(false)
  const [token, setToken] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [copied, setCopied] = useState(false)

  useEffect(() => {
    const controller = new AbortController()
    void portfolioFetch(url, { signal: controller.signal }).then(async res => {
      if (!res.ok) throw new Error('MCP 토큰 상태를 조회할 수 없습니다.')
      const value: TokenStatus = await res.json()
      if (!controller.signal.aborted) {
        setStatus(value)
        setAllowFamily(value.family_read)
      }
    }).catch(e => { if (!controller.signal.aborted) setError(e.message) })
    return () => controller.abort()
  }, [])

  async function changeToken(method: 'POST' | 'DELETE') {
    if (status?.created_at && !window.confirm('기존 MCP 토큰이 즉시 무효화됩니다. 계속할까요?')) return
    setBusy(true)
    setError('')
    setCopied(false)
    try {
      const endpoint = method === 'POST' && allowFamily ? url + '?family_read=true' : url
      const res = await portfolioFetch(endpoint, { method })
      if (!res.ok) throw new Error('MCP 토큰을 변경할 수 없습니다.')
      if (method === 'DELETE') {
        setStatus({ created_at: null, family_read: false })
        setAllowFamily(false)
        setToken('')
      } else {
        const value: TokenStatus & { token: string } = await res.json()
        setStatus({ created_at: value.created_at, family_read: value.family_read })
        setToken(value.token)
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : 'MCP 토큰을 변경할 수 없습니다.')
    } finally {
      setBusy(false)
    }
  }

  async function copyToken() {
    try {
      await navigator.clipboard.writeText(token)
      setCopied(true)
      setError('')
    } catch {
      setError('복사할 수 없습니다. 토큰을 선택해 직접 복사하세요.')
    }
  }

  return (
    <Card title="MCP 토큰" sub="기본 권한은 내 포트폴리오 조회와 내 전략 관리입니다.">
      <div className="kb-connection">
        <p role="status">
          {status?.created_at ? `발급됨 · ${status.created_at} UTC · ${status.family_read ? '가족 조회 허용' : '개인 전용'}`
            : status ? '발급된 토큰 없음' : error ? '상태 확인 실패' : '상태 확인 중…'}
        </p>
        <label className="token-permission">
          <input type="checkbox" checked={allowFamily} disabled={busy || !status}
            onChange={e => setAllowFamily(e.target.checked)} />
          새 토큰에 가족 전체 수량과 포트폴리오 요약 조회 허용
        </label>
        <p className="card-sub">이 선택은 토큰 발급·재발급 시 적용됩니다. OAuth 연결은 연결 승인 화면에서 별도로 선택합니다.</p>
        <div className="kb-actions">
          <button className="button primary" type="button" disabled={busy || !status} onClick={() => void changeToken('POST')}>
            {status?.created_at ? '토큰 재발급' : '토큰 발급'}
          </button>
          {status?.created_at && <button className="button" type="button" disabled={busy} onClick={() => void changeToken('DELETE')}>
            토큰 폐기
          </button>}
        </div>
        {token && <>
          <p>토큰은 발급 직후에만 표시됩니다. MCP 클라이언트의 <code>Authorization: Bearer</code> 헤더에 넣으세요.</p>
          <form>
            <label>새 토큰<input readOnly autoComplete="off" spellCheck={false} value={token} onFocus={e => e.target.select()} /></label>
            <div className="kb-actions">
              <button type="button" className="button" disabled={busy} onClick={() => void copyToken()}>{copied ? '복사됨' : '토큰 복사'}</button>
              <button type="button" className="button" onClick={() => { setToken(''); setCopied(false) }}>닫기</button>
            </div>
          </form>
        </>}
        {error && <div className="error-banner" role="alert">{error}</div>}
      </div>
    </Card>
  )
}
