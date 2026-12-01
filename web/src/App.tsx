import { useCallback, useEffect, useRef, useState } from 'react'
import { api, type Dashboard, type FamilySession, type PortfolioView, type Session } from './api'
import {
  AlertsCard,
  AssetClassCard,
  ExposuresCard,
  FxLine,
  GroupsCard,
  KpiRow,
  MonitoredStocksCard,
  NotesCard,
  SectorCard,
  SectorChangesCard,
  TopHoldingsCard,
} from './components/Cards'
import { AccountMenu } from './components/AccountMenu'
import { HoldingsTable } from './components/HoldingsTable'
import { SettingsPage } from './components/SettingsPage'
import { TooltipProvider } from './components/Tooltip'

interface Data extends Dashboard {
  loadedAt: Date
}

type Page = 'dashboard' | 'settings'

const POLL_MS = 30_000

function readHashPage(): Page {
  return window.location.hash === '#settings' ? 'settings' : 'dashboard'
}

export default function App() {
  const [session, setSession] = useState<Session | null>(null)
  const [error, setError] = useState('')
  const serial = useRef(0)
  const refresh = useCallback(async () => {
    const id = ++serial.current
    try {
      const res = await fetch('/api/auth/session', { cache: 'no-store' })
      if (!res.ok) throw new Error('로그인 상태를 확인하지 못했습니다.')
      const next: Session = await res.json()
      if (id === serial.current) { setSession(next); setError('') }
    } catch (e) {
      if (id === serial.current) setError(e instanceof Error ? e.message : String(e))
    }
  }, [])
  useEffect(() => {
    const expired = () => { setSession(null); void refresh() }
    const visible = () => { if (document.visibilityState === 'visible') void refresh() }
    void refresh()
    const timer = window.setInterval(visible, POLL_MS)
    window.addEventListener('focus', visible)
    window.addEventListener('session-expired', expired)
    return () => {
      window.clearInterval(timer)
      window.removeEventListener('focus', visible)
      window.removeEventListener('session-expired', expired)
    }
  }, [refresh])

  if (!session?.user) return <main className="login-page">
    <section className="card login-card">
      <h1>가족 포트폴리오</h1>
      <p>내 계좌와 투자 전략을 관리하고, 초대한 가족과 함께 보유 현황을 확인하세요.</p>
      {error ? <><p role="alert">{error}</p><button className="button" onClick={() => void refresh()}>다시 시도</button></>
        : !session ? <p role="status">로그인 상태 확인 중…</p>
        : session.configured ? <><a className="button primary" href={session.login_url}>Google 계정으로 로그인</a>
          {new URLSearchParams(window.location.search).get('signin') === 'cancelled' && <p role="status">로그인이 취소되었습니다.</p>}</>
        : <p role="status">Google 로그인을 사용하려면 서버에 OAuth 클라이언트 ID와 보안 비밀번호를 설정하세요.</p>}
    </section>
  </main>

  return <Workspace key={session.user.id + '/' + session.user.parent_id} session={session} refresh={refresh} />
}

function Workspace({ session, refresh }: { session: FamilySession; refresh: () => Promise<void> }) {
  const [view, setView] = useState<PortfolioView>(session.user.parent_id ? 'personal' : 'combined')
  return <PortfolioScreen key={view} session={session} view={view} setView={setView} refresh={refresh} />
}

function PortfolioScreen({ session, view, setView, refresh }: {
  session: FamilySession
  view: PortfolioView
  setView: (view: PortfolioView) => void
  refresh: () => Promise<void>
}) {
  const editable = view === 'personal' || session.user.parent_id === null
  const confirmLeave = () => !settingsDirty || window.confirm('저장되지 않은 변경사항을 버리고 이동할까요?')
  const requestId = useRef(0)
  const [data, setData] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [page, setPage] = useState<Page>(() => readHashPage())
  const [settingsDirty, setSettingsDirty] = useState(false)

  const load = useCallback(async () => {
    const id = ++requestId.current
    setLoading(true)
    try {
      const dashboard = await api.dashboard(view)
      if (id !== requestId.current) return
      setData({ ...dashboard, loadedAt: new Date() })
      setError(null)
    } catch (e) {
      if (id === requestId.current) setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (id === requestId.current) setLoading(false)
    }
  }, [view])

  // MCP로 데이터가 바뀌므로 대시보드 화면에서 주기적으로 다시 읽는다 (탭이 보일 때만)
  useEffect(() => {
    void load()
  }, [load])

  useEffect(() => {
    if (editable && page !== 'dashboard') return
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, POLL_MS)
    return () => window.clearInterval(timer)
  }, [load, page, editable])

  useEffect(() => {
    const sync = () => setPage(readHashPage())
    window.addEventListener('hashchange', sync)
    window.addEventListener('popstate', sync)
    return () => {
      window.removeEventListener('hashchange', sync)
      window.removeEventListener('popstate', sync)
    }
  }, [])

  useEffect(() => {
    if (page !== 'settings' || !settingsDirty) return
    const onBeforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault()
    }
    window.addEventListener('beforeunload', onBeforeUnload)
    return () => window.removeEventListener('beforeunload', onBeforeUnload)
  }, [page, settingsDirty])

  const navigate = (next: Page) => {
    if (next === page) return
    if (page === 'settings' && settingsDirty) {
      if (!window.confirm('저장되지 않은 변경사항이 있습니다. 대시보드로 이동할까요?')) return
    }
    setSettingsDirty(false)
    setPage(next)
    const targetHash = next === 'settings' ? '#settings' : ''
    if (window.location.hash !== targetHash) {
      window.history.pushState(null, '', targetHash || window.location.pathname + window.location.search)
    }
    if (next === 'dashboard') void load()
  }

  const s = data?.summary

  return (
    <TooltipProvider>
      <div className="page">
        <div className="portfolio-bar">
          {session.user.parent_id ? <div className="toggle" role="group" aria-label="포트폴리오 선택">
            {(['personal','combined'] as const).map(v => <button key={v} type="button" aria-pressed={view === v}
              onClick={() => { if (view !== v && confirmLeave()) setView(v) }}>
              {v === 'personal' ? '개인 포트폴리오' : '통합 포트폴리오'}
            </button>)}
          </div> : <strong>통합 포트폴리오</strong>}
          <AccountMenu session={session} refresh={refresh} confirmLeave={confirmLeave} />
        </div>
        <header className="topbar">
          <div>
            <h1>{view === 'personal' && s?.settings.title === '가족 포트폴리오' ? '내 포트폴리오' : s?.settings.title ?? '포트폴리오'}</h1>
            {s && (
              <p className="meta">
                <span>평가 기준일 {s.settings.valuationDate ?? '미지정'}</span>
                <span>전략 개정일 {s.settings.strategyRevisedAt ?? '미지정'}</span>
                {view === 'combined' && session.members.length > 1
                  ? <span>원화 평가액은 각 계좌의 포트폴리오 환율로 환산</span>
                  : <FxLine s={s} />}
              </p>
            )}
          </div>
          <div className="topbar-actions">
            {editable && <nav className="toggle" aria-label="화면 전환">
              <button
                type="button"
                aria-pressed={page === 'dashboard'}
                onClick={() => navigate('dashboard')}
              >
                대시보드
              </button>
              <button
                type="button"
                aria-pressed={page === 'settings'}
                onClick={() => navigate('settings')}
              >
                설정{settingsDirty && page === 'settings' ? ' •' : ''}
              </button>
            </nav>}
            {data && <span className="muted">{data.loadedAt.toLocaleTimeString('ko-KR')} 갱신</span>}
            <button type="button" className="button" onClick={() => void load()} disabled={loading}>
              {loading ? '불러오는 중…' : '새로고침'}
            </button>
          </div>
        </header>

        {error && (
          <div className="error-banner" role="alert">
            데이터를 불러오지 못했습니다: {error}
            {!data && <> — Rocket 서버(<code>server/</code> 에서 <code>cargo run</code>)가 실행 중인지 확인하세요.</>}
          </div>
        )}

        {s && data && (
          <main className={loading && page === 'dashboard' ? 'dim' : undefined} aria-busy={loading}>
            {editable && page === 'settings' ? (
              <SettingsPage data={data} onSaved={load} onDirtyChange={setSettingsDirty} />
            ) : s.holdingCount === 0 && s.stockCount === 0 ? (
              <>
                <div className="card empty-state">
                  <h2>보유 종목이 없습니다</h2>
                  <p>
                    {editable ? '내 증권사 잔고 엑셀(.xlsx) 파일을 가져오면 계좌와 보유 종목이 등록됩니다.' : '가족 구성원이 잔고를 등록하면 여기에 표시됩니다.'}
                  </p>
                </div>
                <HoldingsTable holdings={data.holdings} total={s.totalValue} onImportSuccess={editable ? load : undefined} />
              </>
            ) : (
              <>
                <KpiRow s={s} />
                <div className="grid two">
                  <AssetClassCard s={s} />
                  <AlertsCard s={s} />
                </div>
                <SectorCard s={s} />
                <MonitoredStocksCard stocks={data.stocks} />
                <div className="grid two">
                  <TopHoldingsCard s={s} />
                  <GroupsCard s={s} />
                </div>
                <ExposuresCard s={s} />
                <HoldingsTable holdings={data.holdings} total={s.totalValue} onImportSuccess={editable ? load : undefined} />
                <div className="grid two">
                  <NotesCard s={s} />
                  <SectorChangesCard changes={data.sectorChanges} />
                </div>
              </>
            )}
          </main>
        )}
      </div>
    </TooltipProvider>
  )
}
