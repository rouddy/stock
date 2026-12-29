import { useCallback, useEffect, useRef, useState } from 'react'
import { api, type Dashboard, type FamilySession, type PortfolioView, type Session } from './api'
import {
  AlertsCard,
  ClassificationStatus,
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
import { AccountsPage } from './components/AccountsPage'
import { HoldingsTable } from './components/HoldingsTable'
import { SectorsPage } from './components/SectorsPage'
import { SettingsPage } from './components/SettingsPage'
import { TooltipProvider } from './components/Tooltip'

interface Data extends Dashboard {
  loadedAt: Date
}

const PAGES = [
  { hash: '#dashboard', label: '대시보드' },
  { hash: '#accounts', label: '계좌' },
  { hash: '#holdings', label: '보유 종목' },
  { hash: '#sectors', label: '섹터' },
  { hash: '#settings', label: '설정' },
] as const

const POLL_MS = 30_000

function PolicyLinks() {
  return <nav className="policy-links" aria-label="서비스 정책">
    <a className="text-link" href="/privacy/">개인정보처리방침</a>
    <a className="text-link" href="/terms/">이용약관</a>
  </nav>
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
      <p>Google 계정의 이메일과 계정 식별자를 로그인과 가족 초대 확인에 사용합니다.</p>
      {error ? <><p role="alert">{error}</p><button className="button" onClick={() => void refresh()}>다시 시도</button></>
        : !session ? <p role="status">로그인 상태 확인 중…</p>
        : session.configured ? <><a className="button primary" href={session.login_url}>Google 계정으로 로그인</a>
          {new URLSearchParams(window.location.search).get('signin') === 'cancelled' && <p role="status">로그인이 취소되었습니다.</p>}</>
        : <p role="status">Google 로그인을 사용하려면 서버에 OAuth 클라이언트 ID와 보안 비밀번호를 설정하세요.</p>}
      <PolicyLinks />
    </section>
  </main>

  return <Workspace key={session.user.id} session={session} refresh={refresh} />
}

function Workspace({ session, refresh }: { session: FamilySession; refresh: () => Promise<void> }) {
  const preference = `stock.portfolio.view.${session.user.id}`
  const [selection, setSelection] = useState<PortfolioView>(() => {
    try {
      return localStorage.getItem(preference) === 'combined' ? 'combined' : 'personal'
    } catch {
      return 'personal'
    }
  })
  const view = session.members.length > 1 ? selection : 'personal'
  const setView = (next: PortfolioView) => {
    setSelection(next)
    try { localStorage.setItem(preference, next) } catch { /* 저장소를 사용할 수 없어도 화면 전환은 유지한다. */ }
  }
  // 탈퇴·해제 직후 이전 가족의 잔고가 남지 않도록 조회 상태까지 교체한다.
  const key = view === 'combined' ? view + '/' + session.members.map(m => m.id).sort((a, b) => a - b).join(',') : view
  return <PortfolioScreen key={key} session={session} view={view} setView={setView} refresh={refresh} />
}

function PortfolioScreen({ session, view, setView, refresh }: {
  session: FamilySession
  view: PortfolioView
  setView: (view: PortfolioView) => void
  refresh: () => Promise<void>
}) {
  const requestId = useRef(0)
  const [data, setData] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [hash, setHash] = useState(() => window.location.hash)
  const [dirty, setDirty] = useState(false)
  const [section, search] = hash.split('?', 2)
  const page = PAGES.find((page) => page.hash === section)?.hash ?? '#dashboard'
  const params = new URLSearchParams(search)
  const accountFilter = params.get('view') === view ? params.get('account') : null
  const sectorId = params.get('sector')
  const confirmLeave = useCallback(() => !dirty || window.confirm('저장되지 않은 변경사항을 버리고 이동할까요?'), [dirty])

  const load = useCallback(async () => {
    const id = ++requestId.current
    setLoading(true)
    try {
      const includeHoldings = window.location.hash.split('?', 1)[0] === '#holdings'
      const dashboard = await api.dashboard(view, includeHoldings)
      if (id !== requestId.current) return
      setData({ ...dashboard, loadedAt: new Date() })
      setError(null)
    } catch (e) {
      if (id === requestId.current) setError(e instanceof Error ? e.message : String(e))
    } finally {
      if (id === requestId.current) setLoading(false)
    }
  }, [view])

  useEffect(() => {
    window.scrollTo(0, 0)
    void load()
  }, [load, page])

  // MCP에서 바뀐 데이터를 조회 화면에 반영한다 (탭이 보일 때만).
  useEffect(() => {
    if (page === '#settings') return
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, POLL_MS)
    return () => window.clearInterval(timer)
  }, [load, page])

  // 링크, 주소창, 브라우저의 뒤로·앞으로 가기를 같은 경로에서 처리한다.
  useEffect(() => {
    const sync = (event: HashChangeEvent) => {
      const next = window.location.hash
      if (next.split('?', 1)[0] !== page) {
        if (!confirmLeave()) {
          window.history.pushState(null, '', event.oldURL)
          return
        }
        setDirty(false)
      }
      setHash(next)
    }
    window.addEventListener('hashchange', sync)
    return () => window.removeEventListener('hashchange', sync)
  }, [page, confirmLeave])

  useEffect(() => {
    if (!dirty) return
    const onBeforeUnload = (e: BeforeUnloadEvent) => e.preventDefault()
    window.addEventListener('beforeunload', onBeforeUnload)
    return () => window.removeEventListener('beforeunload', onBeforeUnload)
  }, [dirty])

  const s = data?.summary

  return (
    <TooltipProvider>
      <div className="page">
        <div className="portfolio-bar">
          {session.members.length > 1 ? (
            <div className="portfolio-choice">
              <select aria-label="포트폴리오 선택" value={view} onChange={event => {
                const next = event.target.value as PortfolioView
                if (view !== next && confirmLeave()) setView(next)
              }}>
                <option value="personal">내 포트폴리오</option>
                <option value="combined">가족 전체 포트폴리오</option>
              </select>
              {view === 'combined' && <span className="view-context">가족 {session.members.length}명 · 내 투자 전략 기준</span>}
            </div>
          ) : <strong>내 포트폴리오</strong>}
          <AccountMenu key={session.user.parent_id ?? 'admin'} session={session} refresh={refresh} confirmLeave={confirmLeave} />
        </div>
        <header className="topbar">
          <div>
            <h1>{view === 'personal' && s?.settings.title && s.settings.title !== '가족 포트폴리오'
              ? s.settings.title : PAGES.find(p => p.hash === page)?.label}</h1>
            {s && (
              <p className="meta">
                <span>{view === 'combined' ? '내 계좌 기준일' : '평가 기준일'} {s.settings.valuationDate ?? '미지정'}</span>
                <span>전략 개정일 {s.settings.strategyRevisedAt ?? '미지정'}</span>
                {view === 'combined' && session.members.length > 1
                  ? <span>원화 평가액은 각 계좌의 포트폴리오 환율로 환산</span>
                  : <FxLine s={s} />}
              </p>
            )}
          </div>
          <div className="topbar-actions">
            {data && <span className="muted">{data.loadedAt.toLocaleTimeString('ko-KR')} 갱신</span>}
            <button type="button" className="button" onClick={() => void load()} disabled={loading}>
              {loading ? '불러오는 중…' : '새로고침'}
            </button>
          </div>
        </header>
        <nav className="tabs page-nav" aria-label="화면 전환">
          {PAGES.map(({ hash, label }) => (
            <a key={hash} href={hash} aria-current={page === hash ? 'page' : undefined}
              className={`tab-btn ${page === hash ? 'active' : ''}`}>
              {label}{hash === page && dirty ? ' •' : ''}
            </a>
          ))}
        </nav>
        {page === '#settings' && <PolicyLinks />}

        {error && (
          <div className="error-banner" role="alert">
            데이터를 불러오지 못했습니다: {error}
            {!data && <> — Rocket 서버(<code>server/</code> 에서 <code>cargo run</code>)가 실행 중인지 확인하세요.</>}
          </div>
        )}

        {loading && (!data || (page === '#holdings' && !data.holdings)) && <p className="muted" role="status">불러오는 중…</p>}
        {s && data && (
          <main className={loading && page === '#dashboard' ? 'dim' : undefined} aria-busy={loading}>
            {page === '#settings' ? (
              <SettingsPage data={data} view={view} memberIds={session.members.map(m => m.id)} initialSectorId={sectorId} onSaved={load} onDirtyChange={setDirty}
                initialTab={params.get('tab')} sourceId={params.get('source')} suggestedTicker={params.get('ticker')} systemAdmin={session.is_system_admin} />
            ) : page === '#accounts' ? (
              <AccountsPage accounts={s.accounts} unassignedValue={s.unassignedAccountValue} view={view} onSaved={load} onDirtyChange={setDirty} />
            ) : page === '#sectors' ? (
              <SectorsPage data={data} view={view} sectorId={sectorId} onSaved={load} />
            ) : page === '#holdings' ? (
              data.holdings && <>
                <HoldingsTable key={accountFilter} holdings={data.holdings} accounts={s.accounts}
                  total={s.totalValue} initialAccount={accountFilter ?? ''} />
                <MonitoredStocksCard stocks={data.stocks} view={view} onSaved={load} />
              </>
            ) : s.holdingCount === 0 && s.stockCount === 0 ? (
              <div className="card empty-state">
                <h2>보유 종목이 없습니다</h2>
                <p><a className="text-link" href="#settings?tab=import">내 증권사 잔고 엑셀 가져오기</a></p>
                <p><a className="text-link" href="#settings?tab=philosophy">투자철학 작성 또는 전략 가져오기</a> · <a className="text-link" href="#settings?tab=allocation">내 자산배분 설정하기</a></p>
              </div>
            ) : (
              <>
                <KpiRow s={s} />
                <ClassificationStatus s={s} />
                <div className="grid two">
                  <AssetClassCard s={s} />
                  <AlertsCard s={s} />
                </div>
                <SectorCard s={s} view={view} />
                <div className="grid two">
                  <TopHoldingsCard s={s} />
                  <GroupsCard s={s} />
                </div>
                <ExposuresCard s={s} />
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
