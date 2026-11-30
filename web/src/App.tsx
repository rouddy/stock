import { useCallback, useEffect, useState } from 'react'
import { api, type Dashboard } from './api'
import {
  AlertsCard,
  AssetClassCard,
  ExposuresCard,
  FxLine,
  GroupsCard,
  KpiRow,
  NotesCard,
  SectorCard,
  SectorChangesCard,
  TopHoldingsCard,
} from './components/Cards'
import { HoldingsTable } from './components/HoldingsTable'
import { TooltipProvider } from './components/Tooltip'

interface Data extends Dashboard {
  loadedAt: Date
}

const POLL_MS = 30_000

export default function App() {
  const [data, setData] = useState<Data | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)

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

  // MCP로 데이터가 바뀌므로 주기적으로 다시 읽는다 (탭이 보일 때만)
  useEffect(() => {
    void load()
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, POLL_MS)
    return () => window.clearInterval(timer)
  }, [load])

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
          <main className={loading ? 'dim' : undefined} aria-busy={loading}>
            {s.holdingCount === 0 ? (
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
