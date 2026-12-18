import { useCallback, useEffect, useState } from 'react'
import { portfolioFetch } from '../api'
import { fmtDateTimeKst } from '../format'
import { Card } from './Cards'
import { KbConnection, type KbConnectionStatus } from './KbConnection'

const url = '/api/integrations'

const labels = {
  koreaexim: '한국수출입은행',
  hana: '하나은행',
  kb: 'KB증권',
  samsungpop: '삼성증권',
  shinhansec: '신한투자증권',
  miraeasset: '미래에셋증권',
  nhsec: 'NH투자증권',
  korsec: '한국투자증권',
  kiwoom: '키움증권',
}

type Provider = keyof typeof labels
type Connection = {
  configured: boolean
  sync_holdings: boolean
  public_fields?: Record<string, string>
  saved_secrets?: string[]
}
type Schedule = {
  interval_hours: number
  fx_provider: Provider | null
  quote_provider: Provider | null
}

type IntegrationStatus = {
  schedule: Schedule
  connections: Partial<Record<Provider, Connection>>
  kb: KbConnectionStatus
  last_run: null | {
    completed_at: string
    report: { fx_rates: number; prices: number; accounts: number; errors: string[] }
  }
  running: boolean
}

const fxSources: Provider[] = ['koreaexim', 'hana', 'kb']
const quoteSources: Provider[] = ['kb', 'korsec', 'kiwoom']
const brokerSources: Provider[] = ['kb', 'samsungpop', 'shinhansec', 'miraeasset', 'nhsec', 'korsec', 'kiwoom']
const connectionProviders: Provider[] = ['koreaexim', 'hana', ...brokerSources]

type Field = { id: string; label: string; secret?: boolean }
const apiKey: Field = { id: 'api_key', label: 'API Key', secret: true }
const appKeys: Field[] = [
  { id: 'app_key', label: 'App Key', secret: true },
  { id: 'app_secret', label: 'App Secret', secret: true },
]
const loginFields: Field[] = [
  { id: 'user_id', label: '조회용 ID' },
  { id: 'user_password', label: '조회용 비밀번호', secret: true },
]
const accountPassword: Field = { id: 'account_password', label: '계좌 비밀번호 (선택)', secret: true }
const accountNumber: Field = { id: 'account_number', label: '계좌번호', secret: true }
const samsungAccountPasswordError = '삼성증권 자동 로그인에 사용할 4자리 계좌 비밀번호를 입력하세요.'
const fields: Record<Provider, Field[]> = {
  koreaexim: [apiKey],
  hana: [apiKey],
  kb: [accountNumber],
  samsungpop: [
    ...loginFields,
    { ...accountPassword, label: '계좌 비밀번호 (자동 로그인 시 필수)' },
    { ...accountNumber, label: '계좌번호 힌트 (선택)' },
  ],
  shinhansec: [...loginFields, accountPassword],
  miraeasset: loginFields,
  nhsec: loginFields,
  korsec: [...appKeys, { ...accountNumber, label: '계좌번호 앞 8자리' }, { id: 'product_code', label: '상품코드 2자리' }],
  kiwoom: appKeys,
}

async function request<T>(path = '', method = 'GET', body?: unknown, signal?: AbortSignal): Promise<T> {
  const res = await portfolioFetch(url + path, {
    method,
    signal,
    cache: 'no-store',
    headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (!res.ok) {
    const text = await res.text()
    throw new Error(text && !text.startsWith('<') ? text : '연동 요청을 처리할 수 없습니다.')
  }
  return (res.status === 202 ? undefined : await res.json()) as T
}

function message(error: unknown) {
  return error instanceof Error ? error.message : '연동 요청을 처리할 수 없습니다.'
}

function ConnectionForm({ provider, connection, disabled, onStatus, onDirty }: {
  provider: Provider
  connection: Connection | undefined
  disabled: boolean
  onStatus: (status: IntegrationStatus) => void
  onDirty: (id: string, dirty: boolean) => void
}) {
  const [entries, setEntries] = useState<Record<string, string>>({})
  const [holdingsDraft, setHoldingsDraft] = useState<boolean | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState('')
  const holdings = holdingsDraft ?? connection?.sync_holdings ?? false
  const changedFields = Object.entries(entries).filter(([id, value]) =>
    value.trim() !== (connection?.public_fields?.[id] ?? ''))
  const dirty = holdings !== (connection?.sync_holdings ?? false) || changedFields.length > 0
  const canSave = dirty || (provider === 'kb' && holdings)
  const broker = brokerSources.includes(provider)
  const savedSecrets = connection?.saved_secrets ?? []
  const samsungAutoLogin = provider === 'samsungpop' &&
    Boolean((entries.user_id ?? connection?.public_fields?.user_id)?.trim()) &&
    (Boolean(entries.user_password?.trim()) || savedSecrets.includes('user_password'))
  const samsungAccountPasswordRequired = samsungAutoLogin && !savedSecrets.includes('account_password')

  useEffect(() => {
    onDirty(provider, dirty)
  }, [provider, onDirty, dirty])

  async function submit(erase: boolean) {
    setError('')
    setSaved('')
    if (!erase && samsungAccountPasswordRequired && !entries.account_password?.trim()) {
      setError(samsungAccountPasswordError)
      return
    }
    setBusy(true)
    try {
      const path = '/connections/' + provider
      const value = erase
        ? await request<IntegrationStatus>(path, 'DELETE')
        : await request<IntegrationStatus>(path, 'POST', {
          sync_holdings: holdings,
          fields: Object.fromEntries(changedFields),
        })
      setEntries({})
      setHoldingsDraft(null)
      onStatus(value)
      setSaved(erase ? '연결을 해제했습니다.' : '저장했습니다.')
    } catch (e) {
      setError(message(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <form className="integration-form" onSubmit={e => { e.preventDefault(); void submit(false) }}>
      {provider === 'kb' && <p className="muted">KB 잔고 응답에는 계좌번호가 없습니다. 보유종목을 반영하려면 키에 연결된 계좌를 원장에 등록하고 같은 계좌번호를 입력하세요. 키를 교체한 뒤에는 계좌번호를 다시 저장하세요.</p>}
      {(['samsungpop', 'shinhansec', 'miraeasset', 'nhsec'] as Provider[]).includes(provider) &&
        <p className="muted">조회용 ID와 비밀번호 또는 서버에 저장한 로그인 세션을 사용합니다.</p>}
      {savedSecrets.length > 0 && <p className="muted">가려진 값은 새 값을 입력하면 교체됩니다.</p>}
      <div className="integration-fields">
        {fields[provider].map(field => (
          <label key={field.id}>
            {field.label}
            <input type={field.secret ? 'password' : 'text'} maxLength={512} autoComplete={field.secret ? 'new-password' : 'off'}
              value={entries[field.id] ?? connection?.public_fields?.[field.id] ?? ''}
              placeholder={savedSecrets.includes(field.id) ? '***********' : undefined}
              aria-required={field.id === 'account_password' && samsungAccountPasswordRequired ? true : undefined}
              disabled={disabled || busy} spellCheck={false}
              onChange={e => { setSaved(''); setEntries(current => ({ ...current, [field.id]: e.target.value })) }} />
          </label>
        ))}
      </div>
      {broker && (
        <label className="integration-check">
          <input type="checkbox" checked={holdings} disabled={disabled || busy}
            onChange={e => { setSaved(''); setHoldingsDraft(e.target.checked) }} />
          보유종목 조회
        </label>
      )}
      <div className="kb-actions">
        <button className="button primary" type="submit" disabled={disabled || busy || !canSave}>
          {busy ? '처리 중…' : provider === 'kb' ? '보유종목 설정 저장' : '연동 정보 저장'}
        </button>
        {connection?.configured && provider !== 'kb' && <button type="button" className="button" disabled={disabled || busy}
          onClick={() => { if (window.confirm(labels[provider] + ' 연결을 해제할까요?')) void submit(true) }}>연결 해제</button>}
      </div>
      {saved && <p role="status">{saved}</p>}
      {error && <div className="error-banner" role="alert">{error}</div>}
    </form>
  )
}

export function Integrations({ onSaved, onDirtyChange }: {
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
}) {
  const [status, setStatus] = useState<IntegrationStatus | null>(null)
  const [draft, setDraft] = useState<Schedule | null>(null)
  const [dirtyConnections, setDirtyConnections] = useState<Record<string, boolean>>({})
  const [working, setWorking] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState('')
  const setDirty = useCallback((id: string, dirty: boolean) => {
    setDirtyConnections(current => ({ ...current, [id]: dirty }))
  }, [])
  const setKbDirty = useCallback((dirty: boolean) => setDirty('kb-keys', dirty), [setDirty])
  const setKbStatus = (kb: KbConnectionStatus) => setStatus(current => current && { ...current, kb })
  const running = status?.running ?? false
  const schedule = draft ?? status?.schedule
  const dirty = !!draft && JSON.stringify(draft) !== JSON.stringify(status?.schedule)

  useEffect(() => {
    onDirtyChange(dirty || Object.values(dirtyConnections).some(Boolean))
  }, [dirty, dirtyConnections, onDirtyChange])

  useEffect(() => {
    const controller = new AbortController()
    void request<IntegrationStatus>('', 'GET', undefined, controller.signal)
      .then(setStatus).catch(e => { if (!controller.signal.aborted) setError(message(e)) })
    return () => controller.abort()
  }, [])

  useEffect(() => {
    if (!running) return
    const controller = new AbortController()
    let timer: number
    const poll = async () => {
      try {
        const value = await request<IntegrationStatus>('', 'GET', undefined, controller.signal)
        if (controller.signal.aborted) return
        setStatus(value)
        if (!value.running) {
          await onSaved()
          return
        }
      } catch (e) {
        if (controller.signal.aborted) return
        setError(message(e))
      }
      if (!controller.signal.aborted) timer = window.setTimeout(() => void poll(), 2000)
    }
    timer = window.setTimeout(() => void poll(), 1000)
    return () => { controller.abort(); window.clearTimeout(timer) }
  }, [running, onSaved])

  async function save(run: boolean) {
    if (!schedule) return
    setWorking(true)
    setError('')
    setSaved('')
    try {
      if (dirty) {
        setStatus(await request<IntegrationStatus>('/schedule', 'POST', schedule))
        setDraft(null)
      }
      if (run) {
        await request('/sync', 'POST', {})
        setStatus(current => current && { ...current, running: true })
      } else {
        setSaved('조회 설정을 저장했습니다.')
      }
    } catch (e) {
      setError(message(e))
    } finally {
      setWorking(false)
    }
  }

  const disabled = !status || working || running
  const report = status?.last_run?.report
  return (
    <div className="settings-panel">
      <Card title="자동 조회" sub="한국 시간 기준으로 실행합니다.">
        {schedule && <form className="integration-form" onSubmit={e => { e.preventDefault(); void save(false) }}>
          <div className="integration-fields">
            <label>환율 조회
              <select disabled={disabled} value={schedule.fx_provider ?? ''}
                onChange={e => { setSaved(''); setDraft({ ...schedule, fx_provider: (e.target.value || null) as Provider | null }) }}>
                <option value="">조회 안 함</option>
                {fxSources.map(p => <option key={p} value={p}>{labels[p]}</option>)}
              </select>
            </label>
            <label>종목 현재가
              <select disabled={disabled} value={schedule.quote_provider ?? ''}
                onChange={e => { setSaved(''); setDraft({ ...schedule, quote_provider: (e.target.value || null) as Provider | null }) }}>
                <option value="">조회 안 함</option>
                {quoteSources.map(p => <option key={p} value={p}>{labels[p]}{p === 'kiwoom' ? ' (국내)' : ''}</option>)}
              </select>
            </label>
          </div>
          <div className="integration-schedule-row">
            <label>조회 주기
              <select disabled={disabled} value={schedule.interval_hours}
                onChange={e => { setSaved(''); setDraft({ ...schedule, interval_hours: Number(e.target.value) }) }}>
                <option value={12}>12시간 · 매일 00:00, 12:00</option>
                <option value={24}>1일 · 매일 00:00</option>
                <option value={168}>7일 · 월요일 00:00</option>
              </select>
            </label>
            <button type="button" className="button primary" disabled={disabled} onClick={() => void save(true)}>
              {running ? '동기화 중…' : 'Sync'}
            </button>
          </div>
          <div className="kb-actions">
            <button className="button" type="submit" disabled={disabled || !dirty}>조회 설정 저장</button>
          </div>
        </form>}
        {!status && !error && <p role="status">연동 설정 확인 중…</p>}
        {saved && <p role="status">{saved}</p>}
        {error && <div className="error-banner" role="alert">{error}</div>}
        {report && status?.last_run && <div className="integration-report" role="status">
          <p>최근 완료 {fmtDateTimeKst(status.last_run.completed_at)}</p>
          <p>환율 {report.fx_rates.toLocaleString('ko-KR')}개 · 현재가 {report.prices.toLocaleString('ko-KR')}개 · 보유계좌 {report.accounts.toLocaleString('ko-KR')}개</p>
          {report.errors.length > 0 && <ul>{report.errors.map((entry, i) => <li key={i}>{entry.replace(/\((\w+)\)/, (match, id: Provider) => labels[id] ? '(' + labels[id] + ')' : match)}</li>)}</ul>}
        </div>}
      </Card>
      {status && (
        <Card title="API 연결">
          <div className="integration-connections">
            {connectionProviders.map(provider => {
              const connection = status.connections[provider]
              const configured = provider === 'kb' ? status.kb.configured : connection?.configured
              return (
                <details key={provider}>
                  <summary>{labels[provider]} <span className="muted">{configured ? '설정됨' : '미설정'}</span></summary>
                  {provider === 'kb' && <KbConnection connection={status.kb} disabled={disabled} onStatus={setKbStatus} onDirtyChange={setKbDirty} />}
                  <ConnectionForm provider={provider} connection={connection} disabled={disabled} onStatus={setStatus} onDirty={setDirty} />
                </details>
              )
            })}
          </div>
        </Card>
      )}
    </div>
  )
}
