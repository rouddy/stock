import { useCallback, useEffect, useMemo, useState, type ReactNode } from 'react'
import { api, type HoldingBreakdown, type PortfolioView, type SectorView, type StockView } from '../api'
import { fmtKrw, fmtNum, fmtPp, fmtWeight } from '../format'

type Read<T> = (signal: AbortSignal) => Promise<T>

// 같은 화면의 정기 갱신 중에는 기존 표를 유지하고, 섹터·ETF·검색어가 바뀌면 이전 응답을 버린다.
export function useSectorQuery<T>(read: Read<T>, refresh?: object, delay = 0) {
  const [state, setState] = useState<{ read: Read<T>; result?: T; error?: string }>()
  const [attempt, setAttempt] = useState(0)
  useEffect(() => {
    const controller = new AbortController()
    const { signal } = controller
    const timer = window.setTimeout(async () => {
      try {
        const result = await read(signal)
        if (!signal.aborted) setState({ read, result })
      } catch (e) {
        if (!signal.aborted) setState({ read, error: e instanceof Error ? e.message : String(e) })
      }
    }, delay)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
    }
  }, [read, refresh, attempt, delay])
  const retry = () => {
    setState(undefined)
    setAttempt((value) => value + 1)
  }
  return { ...(state?.read === read ? state : {}), retry }
}

export function RequestError({ message, retry }: { message: string; retry: () => void }) {
  return <div className="sector-error" role="alert">
    <span>{message}</span>
    <button type="button" className="button sm" onClick={retry}>다시 시도</button>
  </div>
}

// 숫자로 시작하는 국내 ETF 코드는 상품명을 함께 표시한다. 명부가 없어도 코드는 남긴다.
export function useEtfNames(view: PortfolioView, symbols: string[]) {
  const codes = symbols.filter((code) => /^\d/.test(code)).join(',')
  const read = useCallback((signal: AbortSignal) => codes
    ? api.etfListings(view, codes.split(','), signal) : Promise.resolve([]), [view, codes])
  const { result } = useSectorQuery(read)
  return useMemo(() => new Map(result?.map((item) => [item.symbol, item.name])), [result])
}

export interface ComparisonProps {
  view: PortfolioView
  sector: SectorView
  stocks: Map<number, StockView>
  applyContribution: boolean
}

interface ComparisonRow {
  key: string
  stock: ReactNode
  reference: number | null
  holding: HoldingBreakdown | null
  current: number | null
  diff: number | null
  detail: ReactNode
}

export function HoldingAmount({ holding, applyContribution }: {
  holding: HoldingBreakdown | null
  applyContribution: boolean
}) {
  if (holding?.allocationPct == null) return null
  return <small className="holding-amount">
    {applyContribution
      ? `${fmtNum(holding.allocationPct, 8)}% 배정 · ${fmtKrw(holding.allocatedValueKrw)}`
      : `보유 ${fmtKrw(holding.fullValueKrw)}`}
  </small>
}

function WeightBar({ label, weight, scale, current }: {
  label: string; weight: number | null; scale: number; current?: boolean
}) {
  return <div className={current ? 'weight-bar current' : 'weight-bar'}>
    <span>{label}</span>
    <span className="weight-track" aria-hidden="true">
      {weight != null && <span style={{ width: `${Math.max(0, weight) / scale * 100}%` }} />}
    </span>
    <span className="num">{weight == null ? '—' : fmtWeight(weight)}</span>
  </div>
}

export function WeightComparison({ reference, applyContribution, rows }: {
  reference: string
  applyContribution: boolean
  rows: ComparisonRow[]
}) {
  const scale = Math.max(1, ...rows.flatMap((row) => [row.reference ?? 0, row.current ?? 0]))
  return <ul className="weight-comparison" aria-label={`보유 비중과 ${reference} 비중 비교`}>
    {rows.map((row) => <li key={row.key}>
      <div className="comparison-name">
        {row.stock}
        <HoldingAmount holding={row.holding} applyContribution={applyContribution} />
      </div>
      <div className="weight-bars">
        <WeightBar label="보유" weight={row.current} scale={scale} current />
        <WeightBar label={reference} weight={row.reference} scale={scale} />
      </div>
      <div className="comparison-diff num">
        <small>보유 − {reference}</small>
        <strong>{row.diff == null ? '—' : fmtPp(row.diff)}</strong>
      </div>
      <div className="comparison-detail">{row.detail}</div>
    </li>)}
  </ul>
}
