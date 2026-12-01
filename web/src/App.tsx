import { useCallback, useEffect, useState } from 'react'
import { api, type Dashboard } from './api'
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
  const [data, setData] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [page, setPage] = useState<Page>(() => readHashPage())
  const [settingsDirty, setSettingsDirty] = useState(false)

  const load = useCallback(async () => {
    setLoading(true)
    try {
      const dashboard = await api.dashboard()
      setData({ ...dashboard, loadedAt: new Date() })
      setError(null)
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [])

  // MCP로 데이터가 바뀌므로 대시보드 화면에서 주기적으로 다시 읽는다 (탭이 보일 때만)
  useEffect(() => {
    void load()
  }, [load])

  useEffect(() => {
    if (page !== 'dashboard') return
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, POLL_MS)
    return () => window.clearInterval(timer)
  }, [load, page])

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
        <header className="topbar">
          <div>
            <h1>{s?.settings.title ?? '가족 포트폴리오'}</h1>
            {s && (
              <p className="meta">
                <span>평가 기준일 {s.settings.valuationDate ?? '미지정'}</span>
                <span>전략 개정일 {s.settings.strategyRevisedAt ?? '미지정'}</span>
                <FxLine s={s} />
              </p>
            )}
          </div>
          <div className="topbar-actions">
            <nav className="toggle" aria-label="화면 전환">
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
            </nav>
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
            {page === 'settings' ? (
              <SettingsPage data={data} onSaved={load} onDirtyChange={setSettingsDirty} />
            ) : s.holdingCount === 0 && s.stockCount === 0 ? (
              <>
                <div className="card empty-state">
                  <h2>보유 종목이 없습니다</h2>
                  <p>
                    <code>server/</code> 에서 <code>cargo run -- seed</code> 로 예제 데이터를 넣거나, 아래에서 증권사 엑셀(.xlsx) 파일을 가져오세요.
                  </p>
                </div>
                <HoldingsTable holdings={data.holdings} total={s.totalValue} onImportSuccess={load} />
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
                <HoldingsTable holdings={data.holdings} total={s.totalValue} onImportSuccess={load} />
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
