import { useEffect, useMemo, useRef, useState } from 'react'
import {
  api,
  type AssetClassConfig,
  type Dashboard,
  type PortfolioView,
  type SectorAllocation,
  type SectorConfig,
  type StockAllocationPayload,
  type StockView,
} from '../api'
import { fmtKrw, fmtNum, fmtPct, fmtPp, fmtSectorAllocations, SECTOR_WEIGHT_EPSILON } from '../format'
import { FamilyClassifications } from './FamilyClassifications'
import { StrategyTemplates } from './StrategyTemplates'
import { PhilosophyEditor } from './PhilosophyEditor'
import { HoldingsImport } from './HoldingsImport'
import { Integrations } from './Integrations'
import { McpToken } from './McpToken'
import { Card } from './Cards'
import { BenchmarkEditor } from './BenchmarkEditor'
import { SegmentedBar } from './Charts'
import { LevelBadge, StatusBadge } from './StatusBadge'
import { TipRows } from './Tooltip'
import { StockTickers } from './StockTickers'
import { StockCatalogEditor } from './StockCatalogEditor'

const EQUITY = 'equity'
const CODE_RE = /^[a-z0-9_]+$/
const UNCLASSIFIED_FILTER = '__unclassified__'

type SettingsTabId = 'allocation' | 'philosophy' | 'import' | 'integrations' | 'tickers' | 'mcp'
type StockTab = 'personal' | 'masters' | 'aliases'

const STOCK_TABS = {
  masters: { title: '공통 종목', sub: '모든 사용자가 공유하는 종목입니다. 원장과 별칭에서 사용하지 않는 종목만 삭제할 수 있습니다.' },
  aliases: { title: '별칭', sub: '티커가 없는 잔고를 가져올 때 증권사별 별칭을 먼저 찾고, 그다음 공통 별칭을 찾습니다. 같은 조건에 여러 종목이 있으면 자동으로 연결하지 않습니다.' },
  personal: { title: '내 원장', sub: '내 원장의 보유 종목과 관심종목을 관리합니다. 현금과 예수금은 티커 없이 둘 수 있습니다.' },
}

const SETTINGS_TABS: { id: SettingsTabId; label: string }[] = [
  { id: 'allocation', label: '자산배분' },
  { id: 'philosophy', label: '투자철학' },
  { id: 'import', label: '엑셀 가져오기' },
  { id: 'integrations', label: '연동' },
  { id: 'tickers', label: '종목 관리' },
  { id: 'mcp', label: 'MCP 토큰' },
]

function slotOf(index: number): number {
  return index < 8 ? index + 1 : 8
}

function parseRequiredWeight(raw: string): number | null {
  const s = raw.trim()
  if (!s) return null
  const n = Number(s)
  if (!Number.isFinite(n) || n < 0 || n > 100) return null
  return n
}

function parseOptionalWeight(raw: string): number | null | 'invalid' {
  const s = raw.trim()
  if (!s) return null
  const n = Number(s)
  if (!Number.isFinite(n) || n < 0 || n > 100) return 'invalid'
  return n
}

function numToStr(n: number | null): string {
  return n == null ? '' : String(n)
}

function TargetSumIndicator({ sum, emptyLabel }: { sum: number; emptyLabel?: string }) {
  if (emptyLabel) {
    return <span className="sum-pill muted">{emptyLabel}</span>
  }
  const diff = sum - 100
  const ok = Math.abs(diff) <= 0.01
  return (
    <span className="sum-pill">
      <StatusBadge status={ok ? 'OK' : diff > 0 ? 'OVER' : 'UNDER'} />
      <span>
        목표 합계 <strong>{fmtPct(sum)}</strong>
        {!ok && <span className="muted"> ({fmtPp(diff)})</span>}
      </span>
    </span>
  )
}

/* ───────────── 1. 대분류 (자산군) 목표 비중 편집 ───────────── */

interface AssetClassDraft {
  key: string
  isNew: boolean
  code: string
  name: string
  targetWeight: string
  tolerancePp: string
}

function toAssetClassDrafts(items: AssetClassConfig[]): AssetClassDraft[] {
  return items.map((a) => ({
    key: a.code,
    isNew: false,
    code: a.code,
    name: a.name,
    targetWeight: String(a.targetWeight),
    tolerancePp: numToStr(a.tolerancePp),
  }))
}

function AssetClassEditor({
  data,
  onSaved,
  onDirtyChange,
  onFilterHoldings,
}: {
  data: Dashboard
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
  onFilterHoldings: (assetClassCode: string) => void
}) {
  const serverItems = data.strategy.assetClasses
  const defaultBand = data.summary.settings.rebalanceBandPp

  const [rows, setRows] = useState<AssetClassDraft[]>(() => toAssetClassDrafts(serverItems))
  const [deletedCodes, setDeletedCodes] = useState<string[]>([])
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ text: string; warnings: string[] } | null>(null)
  const newSeq = useRef(1)

  const isDirty = useMemo(() => {
    if (deletedCodes.length > 0) return true
    if (rows.length !== serverItems.length) return true
    return rows.some((r, idx) => {
      const s = serverItems[idx]
      if (!s || r.isNew || r.code !== s.code) return true
      if (r.name.trim() !== s.name) return true
      if (Number(r.targetWeight) !== s.targetWeight) return true
      const tol = r.tolerancePp.trim() === '' ? null : Number(r.tolerancePp)
      if (tol !== s.tolerancePp) return true
      return false
    })
  }, [rows, deletedCodes, serverItems])

  useEffect(() => {
    onDirtyChange(isDirty)
  }, [isDirty, onDirtyChange])

  // 저장 직후 또는 저장되지 않은 편집이 없을 때 서버 최신 값과 동기화
  const dirtyRef = useRef(isDirty)
  dirtyRef.current = isDirty
  const forceSyncRef = useRef(false)
  useEffect(() => {
    if (forceSyncRef.current || !dirtyRef.current) {
      forceSyncRef.current = false
      setRows(toAssetClassDrafts(serverItems))
      setDeletedCodes([])
    }
  }, [serverItems])

  const viewByCode = useMemo(
    () => new Map(data.summary.assetClasses.map((a) => [a.code, a])),
    [data.summary.assetClasses],
  )
  const countByCode = useMemo(() => {
    const map = new Map<string, number>()
    for (const s of data.stocks) {
      map.set(s.assetClass, (map.get(s.assetClass) ?? 0) + 1)
    }
    return map
  }, [data.stocks])

  const targetSum = useMemo(
    () =>
      rows.reduce((acc, r) => {
        const n = Number(r.targetWeight)
        return acc + (Number.isFinite(n) && n > 0 ? n : 0)
      }, 0),
    [rows],
  )

  const previewSegments = useMemo(
    () =>
      rows.map((r, i) => {
        const val = Number(r.targetWeight)
        const safe = Number.isFinite(val) && val > 0 ? val : 0
        const label = r.name.trim() || r.code || '새 대분류'
        return {
          key: r.key,
          name: label,
          value: safe,
          slot: slotOf(i),
          tip: <TipRows title={label} rows={[{ label: '목표 비중', value: fmtPct(safe) }]} />,
        }
      }),
    [rows],
  )

  const updateRow = (key: string, patch: Partial<AssetClassDraft>) => {
    setRows((prev) => prev.map((r) => (r.key === key ? { ...r, ...patch } : r)))
    setError(null)
    setNotice(null)
  }

  const moveRow = (index: number, delta: -1 | 1) => {
    const target = index + delta
    if (target < 0 || target >= rows.length) return
    setRows((prev) => {
      const next = [...prev]
      ;[next[index], next[target]] = [next[target], next[index]]
      return next
    })
    setError(null)
    setNotice(null)
  }

  const addRow = () => {
    const seq = newSeq.current++
    setRows((prev) => [
      ...prev,
      { key: `new-${seq}`, isNew: true, code: '', name: '', targetWeight: '0', tolerancePp: '' },
    ])
    setError(null)
    setNotice(null)
  }

  const removeRow = (row: AssetClassDraft) => {
    if (!row.isNew) {
      if (row.code === EQUITY) return
      if ((countByCode.get(row.code) ?? 0) > 0) return
      setDeletedCodes((prev) => (prev.includes(row.code) ? prev : [...prev, row.code]))
    }
    setRows((prev) => prev.filter((r) => r.key !== row.key))
    setError(null)
    setNotice(null)
  }

  const reset = () => {
    setRows(toAssetClassDrafts(serverItems))
    setDeletedCodes([])
    setError(null)
    setNotice(null)
  }

  const handleSave = async () => {
    setError(null)
    setNotice(null)

    const seenCodes = new Set<string>()
    const upsert = []
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i]
      const code = r.code.trim().toLowerCase()
      const name = r.name.trim()
      if (!code) {
        setError(`${i + 1}번째 행의 코드를 입력하세요 (예: commodity, real_estate)`)
        return
      }
      if (!CODE_RE.test(code)) {
        setError(`코드 '${code}'는 영문 소문자, 숫자, 밑줄(_)만 사용할 수 있습니다`)
        return
      }
      if (seenCodes.has(code)) {
        setError(`코드 '${code}'가 중복됩니다`)
        return
      }
      seenCodes.add(code)

      if (!name) {
        setError(`코드 '${code}'의 대분류 이름을 입력하세요`)
        return
      }
      const tw = parseRequiredWeight(r.targetWeight)
      if (tw == null) {
        setError(`'${name}'의 목표 비중은 0~100 사이의 숫자여야 합니다`)
        return
      }
      const tol = parseOptionalWeight(r.tolerancePp)
      if (tol === 'invalid') {
        setError(`'${name}'의 허용 범위는 0~100 사이의 숫자이거나 비워 두어야 합니다`)
        return
      }
      upsert.push({
        code,
        name,
        target_weight: tw,
        tolerance_pp: tol,
        sort_order: i + 1,
      })
    }

    // 삭제 예정 코드 중 새로 같은 코드를 다시 추가한 경우는 삭제 목록에서 제외
    const finalDeletes = deletedCodes.filter((c) => !seenCodes.has(c))

    setSaving(true)
    try {
      const res = await api.saveAssetClasses({ upsert, delete: finalDeletes })
      forceSyncRef.current = true
      await onSaved()
      setNotice({ text: '대분류 비중 설정을 저장했습니다.', warnings: res.warnings })
    } catch (e) {
      forceSyncRef.current = false
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  return (
    <Card
      title="1. 대분류 (자산군) 목표 비중"
      sub={`현금·채권·현물(금)·주식 위험자산 등 대분류와 포트폴리오 전체 대비 목표 비중을 편집합니다 · 허용 범위 미입력 시 기본값(±${defaultBand}%p) 적용`}
      actions={
        <div className="editor-head-actions">
          <TargetSumIndicator sum={targetSum} />
          <button type="button" className="button sm" onClick={addRow}>
            + 대분류 추가
          </button>
        </div>
      }
    >
      {rows.length > 0 && (
        <div className="seg-chart compact-preview">
          <SegmentedBar label="목표" segments={previewSegments} />
        </div>
      )}

      <div className="table-wrap">
        <table className="data editor-table">
          <thead>
            <tr>
              <th>순서</th>
              <th>코드</th>
              <th>대분류명</th>
              <th className="num">목표 비중</th>
              <th className="num">허용 범위</th>
              <th className="num">현재 비중 · 종목</th>
              <th>작업</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r, idx) => {
              const view = !r.isNew ? viewByCode.get(r.code) : undefined
              const count = !r.isNew ? (countByCode.get(r.code) ?? 0) : 0
              const isEquity = !r.isNew && r.code === EQUITY
              const deleteBlocked = isEquity || count > 0
              const deleteTitle = isEquity
                ? '주식 위험자산(equity)은 섹터 계산의 기준이라 삭제할 수 없습니다'
                : count > 0
                  ? `이 대분류에 속한 종목 ${count}개가 있어 삭제할 수 없습니다. 아래에서 먼저 종목의 대분류를 변경하세요`
                  : '이 대분류 삭제'
              return (
                <tr key={r.key} className={r.isNew ? 'row-dirty' : undefined}>
                  <td className="nowrap order-cell">
                    <span className="swatch" style={{ background: `var(--series-${slotOf(idx)})` }} />
                    <button
                      type="button"
                      className="icon-btn"
                      onClick={() => moveRow(idx, -1)}
                      disabled={idx === 0}
                      aria-label="위로 이동"
                      title="위로 이동"
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      className="icon-btn"
                      onClick={() => moveRow(idx, 1)}
                      disabled={idx === rows.length - 1}
                      aria-label="아래로 이동"
                      title="아래로 이동"
                    >
                      ↓
                    </button>
                  </td>
                  <td className="nowrap">
                    {r.isNew ? (
                      <input
                        type="text"
                        className="cell-input code-input"
                        value={r.code}
                        onChange={(e) => updateRow(r.key, { code: e.target.value.toLowerCase() })}
                        placeholder="예: commodity"
                        aria-label="새 대분류 코드"
                      />
                    ) : (
                      <span className="code-badge">
                        <code>{r.code}</code>
                        {isEquity && <span className="chip">기준</span>}
                      </span>
                    )}
                  </td>
                  <td>
                    <input
                      type="text"
                      className="cell-input name-input"
                      value={r.name}
                      onChange={(e) => updateRow(r.key, { name: e.target.value })}
                      placeholder="예: 현물, 채권, 현금"
                      aria-label="대분류 이름"
                    />
                  </td>
                  <td className="num">
                    <div className="input-unit">
                      <input
                        type="number"
                        className="cell-input num-input"
                        min={0}
                        max={100}
                        step={0.5}
                        value={r.targetWeight}
                        onChange={(e) => updateRow(r.key, { targetWeight: e.target.value })}
                        aria-label={`${r.name || r.code} 목표 비중`}
                      />
                      <span>%</span>
                    </div>
                  </td>
                  <td className="num">
                    <div className="input-unit">
                      <input
                        type="number"
                        className="cell-input num-input"
                        min={0}
                        max={100}
                        step={0.5}
                        value={r.tolerancePp}
                        onChange={(e) => updateRow(r.key, { tolerancePp: e.target.value })}
                        placeholder={`기본 ${defaultBand}`}
                        aria-label={`${r.name || r.code} 허용 범위`}
                      />
                      <span>%p</span>
                    </div>
                  </td>
                  <td className="num nowrap">
                    {view ? (
                      <div className="ref-metric">
                        <span>{fmtPct(view.currentWeight)}</span>
                        {count > 0 ? (
                          <button
                            type="button"
                            className="link-btn"
                            onClick={() => onFilterHoldings(r.code)}
                            title="아래 종목 목록에서 이 대분류의 종목 보기"
                          >
                            {count}종목
                          </button>
                        ) : (
                          <span className="muted">0종목</span>
                        )}
                      </div>
                    ) : (
                      <span className="muted">신규</span>
                    )}
                  </td>
                  <td className="nowrap">
                    <button
                      type="button"
                      className="button sm danger"
                      onClick={() => removeRow(r)}
                      disabled={deleteBlocked}
                      title={deleteTitle}
                    >
                      삭제
                    </button>
                  </td>
                </tr>
              )
            })}
          </tbody>
        </table>
      </div>

      {error && (
        <div className="error-banner inline-banner" role="alert">
          {error}
        </div>
      )}
      {notice && (
        <div className="success-banner inline-banner" role="status">
          <strong>{notice.text}</strong>
          {notice.warnings.length > 0 && (
            <ul className="banner-warnings">
              {notice.warnings.map((w, i) => (
                <li key={i}>{w}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      <div className="save-bar">
        <div className="save-bar-info">
          {deletedCodes.length > 0 && <span className="warn-text">삭제 예정: {deletedCodes.join(', ')}</span>}
          {isDirty && deletedCodes.length === 0 && <span className="muted">저장되지 않은 변경사항이 있습니다</span>}
          {!isDirty && <span className="muted">자산군은 8개 이하로 유지하면 대시보드 차트 색상이 겹치지 않습니다</span>}
        </div>
        <div className="save-bar-actions">
          <button type="button" className="button" onClick={reset} disabled={!isDirty || saving}>
            되돌리기
          </button>
          <button type="button" className="button primary" onClick={() => void handleSave()} disabled={!isDirty || saving}>
            {saving ? '저장 중…' : '대분류 저장'}
          </button>
        </div>
      </div>
    </Card>
  )
}

/* ───────────── 2. 위험자산 섹터 및 목표 비중 편집 ───────────── */

interface SectorDraft {
  key: string
  id: number | null
  name: string
  description: string
  benchmarkEtfs: string[]
  targetWeight: string
  maxWeight: string
  tolerancePp: string
}

function toSectorDrafts(items: SectorConfig[]): SectorDraft[] {
  return items.map((s) => ({
    key: `id-${s.id}`,
    id: s.id,
    name: s.name,
    description: s.description,
    benchmarkEtfs: s.benchmarkEtfs,
    targetWeight: String(s.targetWeight),
    maxWeight: numToStr(s.maxWeight),
    tolerancePp: numToStr(s.tolerancePp),
  }))
}

function SectorEditor({
  data,
  view,
  initialSectorId,
  onSaved,
  onDirtyChange,
  onFilterHoldingsBySector,
}: {
  data: Dashboard
  view: PortfolioView
  initialSectorId: string | null
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
  onFilterHoldingsBySector: (sectorId: number) => void
}) {
  const serverItems = data.strategy.sectors
  const defaultBand = data.summary.settings.rebalanceBandPp
  const equityClass = data.strategy.assetClasses.find((a) => a.code === EQUITY)
  const equityTarget = equityClass?.targetWeight ?? 0
  const equityName = equityClass?.name ?? '주식 위험자산'

  const [rows, setRows] = useState<SectorDraft[]>(() => toSectorDrafts(serverItems))
  const [benchmarkKey, setBenchmarkKey] = useState(`id-${initialSectorId}`)
  const selected = rows.find((r) => r.key === benchmarkKey) ?? rows[0]
  const savedNewSectorName = useRef<string | null>(null)
  const benchmarkRef = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (!initialSectorId) return
    setBenchmarkKey(`id-${initialSectorId}`)
    const frame = requestAnimationFrame(() => {
      const target = initialSectorId === 'all' ? benchmarkRef.current?.closest('.card') : benchmarkRef.current
      target?.scrollIntoView({ block: 'start' })
    })
    return () => cancelAnimationFrame(frame)
  }, [initialSectorId])
  const [deletedItems, setDeletedItems] = useState<{ id: number; name: string }[]>([])
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ text: string; warnings: string[] } | null>(null)
  const newSeq = useRef(1)

  const isDirty = useMemo(() => {
    if (deletedItems.length > 0) return true
    if (rows.length !== serverItems.length) return true
    return rows.some((r, idx) => {
      const s = serverItems[idx]
      if (!s || r.id !== s.id) return true
      if (r.name.trim() !== s.name) return true
      if (r.description.trim() !== s.description) return true
      if (r.benchmarkEtfs.join() !== s.benchmarkEtfs.join()) return true
      if (Number(r.targetWeight) !== s.targetWeight) return true
      const max = r.maxWeight.trim() === '' ? null : Number(r.maxWeight)
      if (max !== s.maxWeight) return true
      const tol = r.tolerancePp.trim() === '' ? null : Number(r.tolerancePp)
      if (tol !== s.tolerancePp) return true
      return false
    })
  }, [rows, deletedItems, serverItems])

  useEffect(() => {
    onDirtyChange(isDirty)
  }, [isDirty, onDirtyChange])

  const dirtyRef = useRef(isDirty)
  const forceSyncRef = useRef(false)
  useEffect(() => {
    if (forceSyncRef.current || !dirtyRef.current) {
      forceSyncRef.current = false
      const drafts = toSectorDrafts(serverItems)
      const created = drafts.find((r) => r.name === savedNewSectorName.current)
      if (created) setBenchmarkKey(created.key)
      savedNewSectorName.current = null
      setRows(drafts)
      setDeletedItems([])
    }
  }, [serverItems])
  useEffect(() => { dirtyRef.current = isDirty }, [isDirty])

  const viewById = useMemo(() => new Map(data.summary.sectors.map((s) => [s.id, s])), [data.summary.sectors])

  // 각 섹터에 속한 종목 수 (보유 + 미보유 모니터링 종목)
  const countBySectorId = useMemo(() => {
    const idByName = new Map(serverItems.map((s) => [s.name.toLowerCase(), s.id]))
    const map = new Map<number, number>()
    for (const st of data.stocks) {
      for (const { sector } of st.sectorAllocations) {
        const sid = idByName.get(sector.toLowerCase())
        if (sid != null) map.set(sid, (map.get(sid) ?? 0) + 1)
      }
    }
    return map
  }, [data.stocks, serverItems])

  const targetSum = useMemo(
    () =>
      rows.reduce((acc, r) => {
        const n = Number(r.targetWeight)
        return acc + (Number.isFinite(n) && n > 0 ? n : 0)
      }, 0),
    [rows],
  )

  const updateRow = (key: string, patch: Partial<SectorDraft>) => {
    setRows((prev) => prev.map((r) => (r.key === key ? { ...r, ...patch } : r)))
    setError(null)
    setNotice(null)
  }

  const moveRow = (index: number, delta: -1 | 1) => {
    const target = index + delta
    if (target < 0 || target >= rows.length) return
    setRows((prev) => {
      const next = [...prev]
      ;[next[index], next[target]] = [next[target], next[index]]
      return next
    })
    setError(null)
    setNotice(null)
  }

  const addRow = () => {
    const seq = newSeq.current++
    setRows((prev) => [
      ...prev,
      { key: `new-${seq}`, id: null, name: '', description: '', benchmarkEtfs: [], targetWeight: '0', maxWeight: '', tolerancePp: '' },
    ])
    setError(null)
    setNotice(null)
  }

  const removeRow = (row: SectorDraft) => {
    if (row.id != null) {
      if ((countBySectorId.get(row.id) ?? 0) > 0) return
      const origName = serverItems.find((s) => s.id === row.id)?.name ?? row.name
      setDeletedItems((prev) => (prev.some((d) => d.id === row.id) ? prev : [...prev, { id: row.id!, name: origName }]))
    }
    setRows((prev) => prev.filter((r) => r.key !== row.key))
    setError(null)
    setNotice(null)
  }

  const reset = () => {
    setRows(toSectorDrafts(serverItems))
    setDeletedItems([])
    setError(null)
    setNotice(null)
  }

  const handleSave = async () => {
    setError(null)
    setNotice(null)

    const seenNames = new Set<string>()
    const upsert = []
    for (let i = 0; i < rows.length; i++) {
      const r = rows[i]
      const name = r.name.trim()
      if (!name) {
        setError(`${i + 1}번째 섹터의 이름을 입력하세요`)
        return
      }
      const lower = name.toLowerCase()
      if (seenNames.has(lower)) {
        setError(`섹터 이름 '${name}'이(가) 중복됩니다`)
        return
      }
      seenNames.add(lower)

      const tw = parseRequiredWeight(r.targetWeight)
      if (tw == null) {
        setError(`'${name}'의 목표 비중은 0~100 사이의 숫자여야 합니다`)
        return
      }
      const maxW = parseOptionalWeight(r.maxWeight)
      if (maxW === 'invalid') {
        setError(`'${name}'의 점검 상한은 0~100 사이의 숫자이거나 비워 두어야 합니다`)
        return
      }
      const tol = parseOptionalWeight(r.tolerancePp)
      if (tol === 'invalid') {
        setError(`'${name}'의 허용 범위는 0~100 사이의 숫자이거나 비워 두어야 합니다`)
        return
      }
      const previous = serverItems.find((s) => s.id === r.id)?.benchmarkEtfs
      upsert.push({
        id: r.id,
        name,
        description: r.description.trim(),
        benchmark_etfs: previous?.join() === r.benchmarkEtfs.join() ? undefined : r.benchmarkEtfs,
        target_weight: tw,
        max_weight: maxW,
        tolerance_pp: tol,
        sort_order: i + 1,
      })
    }

    setSaving(true)
    try {
      const res = await api.saveSectors({ upsert, delete_ids: deletedItems.map((d) => d.id) })
      savedNewSectorName.current = selected?.id === null ? selected.name.trim() : null
      forceSyncRef.current = true
      await onSaved()
      setNotice({ text: '위험자산 섹터 설정을 저장했습니다.', warnings: res.warnings })
    } catch (e) {
      forceSyncRef.current = false
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  return (
    <Card
      title="2. 위험자산 섹터 및 목표 비중"
      sub={`${equityName}(목표 ${fmtPct(equityTarget, 0)}) 내부의 섹터와 비중을 편집합니다 · 섹터명을 변경해도 소속 종목은 그대로 유지됩니다`}
      actions={
        <div className="editor-head-actions">
          <TargetSumIndicator sum={targetSum} emptyLabel={rows.length === 0 ? '섹터 없음' : undefined} />
          <button type="button" className="button sm" onClick={addRow}>
            + 섹터 추가
          </button>
        </div>
      }
    >
      {rows.length === 0 ? (
        <p className="empty">등록된 섹터가 없습니다. '+ 섹터 추가' 버튼으로 섹터를 만들어 보세요.</p>
      ) : (
        <div className="table-wrap">
          <table className="data editor-table">
            <thead>
              <tr>
                <th>순서</th>
                <th>섹터명</th>
                <th>설명</th>
                <th className="num">목표 비중</th>
                <th className="num">포트폴리오 전체</th>
                <th className="num">점검 상한</th>
                <th className="num">허용 범위</th>
                <th className="num">현재 비중 · 종목</th>
                <th>작업</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((r, idx) => {
                const view = r.id != null ? viewById.get(r.id) : undefined
                const count = r.id != null ? (countBySectorId.get(r.id) ?? 0) : 0
                const twNum = Number(r.targetWeight)
                const totalTarget = Number.isFinite(twNum) && twNum >= 0 ? (equityTarget * twNum) / 100 : 0
                const deleteBlocked = count > 0
                const deleteTitle = deleteBlocked
                  ? `포함된 종목 ${count}개가 있어 삭제할 수 없습니다. 아래에서 먼저 종목의 섹터를 변경하세요`
                  : '이 섹터 삭제'
                return (
                  <tr key={r.key} className={r.id == null ? 'row-dirty' : undefined}>
                    <td className="nowrap order-cell">
                      <button
                        type="button"
                        className="icon-btn"
                        onClick={() => moveRow(idx, -1)}
                        disabled={idx === 0}
                        aria-label="위로 이동"
                        title="위로 이동"
                      >
                        ↑
                      </button>
                      <button
                        type="button"
                        className="icon-btn"
                        onClick={() => moveRow(idx, 1)}
                        disabled={idx === rows.length - 1}
                        aria-label="아래로 이동"
                        title="아래로 이동"
                      >
                        ↓
                      </button>
                    </td>
                    <td>
                      <input
                        type="text"
                        className="cell-input sector-name-input"
                        value={r.name}
                        onChange={(e) => updateRow(r.key, { name: e.target.value })}
                        placeholder="예: AI Infrastructure"
                        aria-label="섹터명"
                      />
                      <button type="button" className="link-btn benchmark-jump"
                        aria-label={`${r.name || '새 섹터'} 벤치마크 ETF 설정`}
                        onClick={() => {
                          setBenchmarkKey(r.key)
                          benchmarkRef.current?.scrollIntoView({ block: 'start' })
                          benchmarkRef.current?.querySelector('input')?.focus({ preventScroll: true })
                        }}>
                        {r.benchmarkEtfs.length ? `벤치마크 ETF ${r.benchmarkEtfs.length}개` : '+ 벤치마크 ETF'}
                      </button>
                    </td>
                    <td>
                      <input
                        type="text"
                        className="cell-input desc-input"
                        value={r.description}
                        onChange={(e) => updateRow(r.key, { description: e.target.value })}
                        placeholder="분류 기준·설명 (선택)"
                        aria-label={`${r.name || '새 섹터'} 설명`}
                      />
                    </td>
                    <td className="num">
                      <div className="input-unit">
                        <input
                          type="number"
                          className="cell-input num-input"
                          min={0}
                          max={100}
                          step={0.5}
                          value={r.targetWeight}
                          onChange={(e) => updateRow(r.key, { targetWeight: e.target.value })}
                          aria-label={`${r.name || '새 섹터'} 목표 비중`}
                        />
                        <span>%</span>
                      </div>
                    </td>
                    <td className="num muted">{fmtPct(totalTarget)}</td>
                    <td className="num">
                      <div className="input-unit">
                        <input
                          type="number"
                          className="cell-input num-input"
                          min={0}
                          max={100}
                          step={0.5}
                          value={r.maxWeight}
                          onChange={(e) => updateRow(r.key, { maxWeight: e.target.value })}
                          placeholder="없음"
                          aria-label={`${r.name || '새 섹터'} 점검 상한`}
                        />
                        <span>%</span>
                      </div>
                    </td>
                    <td className="num">
                      <div className="input-unit">
                        <input
                          type="number"
                          className="cell-input num-input"
                          min={0}
                          max={100}
                          step={0.5}
                          value={r.tolerancePp}
                          onChange={(e) => updateRow(r.key, { tolerancePp: e.target.value })}
                          placeholder={`기본 ${defaultBand}`}
                          aria-label={`${r.name || '새 섹터'} 허용 범위`}
                        />
                        <span>%p</span>
                      </div>
                    </td>
                    <td className="num nowrap">
                      {view ? (
                        <div className="ref-metric">
                          <span>{fmtPct(view.weightInEquity)}</span>
                          {count > 0 && r.id != null ? (
                            <button
                              type="button"
                              className="link-btn"
                              onClick={() => onFilterHoldingsBySector(r.id!)}
                              title={`소속 종목 보기: ${view.holdings.join(', ')}`}
                            >
                              {count}종목
                            </button>
                          ) : (
                            <span className="muted">0종목</span>
                          )}
                        </div>
                      ) : (
                        <span className="muted">신규</span>
                      )}
                    </td>
                    <td className="nowrap">
                      <button
                        type="button"
                        className="button sm danger"
                        onClick={() => removeRow(r)}
                        disabled={deleteBlocked}
                        title={deleteTitle}
                      >
                        삭제
                      </button>
                    </td>
                  </tr>
                )
              })}
            </tbody>
          </table>
        </div>
      )}

      <div ref={benchmarkRef} className="benchmark-anchor">
        {selected && <BenchmarkEditor view={view} rows={rows} selected={selected} saving={saving}
          onSelect={setBenchmarkKey} onChange={(benchmarkEtfs) => updateRow(selected.key, { benchmarkEtfs })} />}
      </div>

      {error && (
        <div className="error-banner inline-banner" role="alert">
          {error}
        </div>
      )}
      {notice && (
        <div className="success-banner inline-banner" role="status">
          <strong>{notice.text}</strong>
          {notice.warnings.length > 0 && (
            <ul className="banner-warnings">
              {notice.warnings.map((w, i) => (
                <li key={i}>{w}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      <div className="save-bar">
        <div className="save-bar-info">
          {deletedItems.length > 0 && (
            <span className="warn-text">삭제 예정: {deletedItems.map((d) => d.name).join(', ')}</span>
          )}
          {isDirty && deletedItems.length === 0 && <span className="muted">저장되지 않은 변경사항이 있습니다</span>}
          {!isDirty && <span className="muted">위험자산 내 목표 합계가 100%가 되도록 맞추는 것을 권장합니다</span>}
        </div>
        <div className="save-bar-actions">
          <button type="button" className="button" onClick={reset} disabled={!isDirty || saving}>
            되돌리기
          </button>
          <button type="button" className="button primary" onClick={() => void handleSave()} disabled={!isDirty || saving}>
            {saving ? '저장 중…' : '섹터 저장'}
          </button>
        </div>
      </div>
    </Card>
  )
}

/* ───────────── 3. 종목(모니터링 · 목표) 및 대분류 · 섹터 지정 ───────────── */

interface StockEdit {
  assetClass: string
  allocations: SectorWeightDraft[]
  targetWeight: string
}

interface SectorWeightDraft {
  sectorId: number
  weight: string
}

function sectorWeightSum(allocations: SectorWeightDraft[]): number {
  return allocations.reduce((sum, a) => sum + (Number(a.weight) || 0), 0)
}

function sameSectorWeights(a: SectorWeightDraft[], b: SectorWeightDraft[]): boolean {
  return a.length === b.length &&
    a.every(({ sectorId, weight }) => b.some((x) => x.sectorId === sectorId && Number(x.weight) === Number(weight)))
}

function parseSectorWeights(
  drafts: SectorWeightDraft[],
  sectorNameById: ReadonlyMap<number, string>,
): SectorAllocation[] | string {
  const allocations: SectorAllocation[] = []
  for (const draft of drafts) {
    const sector = sectorNameById.get(draft.sectorId)
    const weight = parseRequiredWeight(draft.weight)
    if (sector == null) return '삭제된 섹터를 목록에서 제거하세요.'
    if (weight == null || weight === 0) return `${sector} 비중은 0%보다 크고 100% 이하여야 합니다.`
    allocations.push({ sector, weight })
  }
  if (sectorWeightSum(drafts) > 100 + SECTOR_WEIGHT_EPSILON) return '섹터 비중 합계는 100% 이하여야 합니다.'
  return allocations
}

function SectorWeightsEditor({
  label,
  allocations,
  sectors,
  onChange,
}: {
  label: string
  allocations: SectorWeightDraft[]
  sectors: ReadonlyMap<number, string>
  onChange: (allocations: SectorWeightDraft[]) => void
}) {
  const available = [...sectors].filter(([id]) => !allocations.some((a) => a.sectorId === id))
  const sum = sectorWeightSum(allocations)
  const remaining = 100 - sum
  const over = remaining < -SECTOR_WEIGHT_EPSILON
  return (
    <div className="sector-weights">
      {allocations.map(({ sectorId, weight }) => {
        const sector = sectors.get(sectorId) ?? '삭제된 섹터'
        return (
          <div className="sector-weight-row" key={sectorId}>
            <label>
              <span>{sector}</span>
              <span className="input-unit">
                <input
                  type="number"
                  min="0"
                  max="100"
                  step="any"
                  className="cell-input num-input"
                  value={weight}
                  aria-label={`${label} ${sector} 비중`}
                  onChange={(e) => onChange(allocations.map((a) =>
                    a.sectorId === sectorId ? { ...a, weight: e.target.value } : a,
                  ))}
                />
                %
              </span>
            </label>
            <button
              type="button"
              className="icon-btn"
              aria-label={`${label} ${sector} 제거`}
              onClick={() => onChange(allocations.filter((a) => a.sectorId !== sectorId))}
            >
              ×
            </button>
          </div>
        )
      })}
      {available.length > 0 && (
        <select
          className="cell-select"
          value=""
          aria-label={`${label} 섹터 추가`}
          onChange={(e) => onChange([...allocations, {
            sectorId: Number(e.target.value),
            weight: remaining > SECTOR_WEIGHT_EPSILON ? String(Number(remaining.toFixed(8))) : '',
          }])}
        >
          <option value="" disabled>+ 섹터 추가</option>
          {available.map(([id, name]) => <option key={id} value={id}>{name}</option>)}
        </select>
      )}
      <small className={over ? 'sector-weight-error' : 'muted'}>
        {over ? `합계 ${fmtNum(sum, 8)}% · 최대 100%` : remaining > SECTOR_WEIGHT_EPSILON
          ? `미분류 ${fmtNum(remaining, 8)}%` : '배정 100%'}
      </small>
    </div>
  )
}

type HeldFilter = '' | 'held' | 'unheld'

function StockAllocationEditor({
  data,
  view,
  hasUnsavedStrategy,
  filterAssetClass,
  filterSector,
  onChangeFilterAssetClass,
  onChangeFilterSector,
  onSaved,
  onDirtyChange,
  sectionRef,
}: {
  data: Dashboard
  view: PortfolioView
  hasUnsavedStrategy: boolean
  filterAssetClass: string
  filterSector: string
  onChangeFilterAssetClass: (v: string) => void
  onChangeFilterSector: (v: string) => void
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
  sectionRef: React.RefObject<HTMLDivElement | null>
}) {
  const assetClasses = data.strategy.assetClasses
  const sectors = data.strategy.sectors
  const stocks = data.stocks

  const sectorIdByName = useMemo(() => new Map(sectors.map((s) => [s.name.toLowerCase(), s.id])), [sectors])
  const sectorNameById = useMemo(() => new Map(sectors.map((s) => [s.id, s.name])), [sectors])
  const assetClassNameByCode = useMemo(() => new Map(assetClasses.map((a) => [a.code, a.name])), [assetClasses])
  const validAssetClassCodes = useMemo(() => new Set(assetClasses.map((a) => a.code)), [assetClasses])

  const [edits, setEdits] = useState<Record<number, StockEdit>>({})
  const [query, setQuery] = useState('')
  const [heldFilter, setHeldFilter] = useState<HeldFilter>('')
  const [selectedIds, setSelectedIds] = useState<Set<number>>(() => new Set())
  const [bulkAssetClass, setBulkAssetClass] = useState(EQUITY)
  const [bulkAllocations, setBulkAllocations] = useState<SectorWeightDraft[]>([])
  const [reason, setReason] = useState('')
  const [saving, setSaving] = useState(false)
  const [deletingId, setDeletingId] = useState<number | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ text: string; warnings: string[] } | null>(null)
  const reasonInputRef = useRef<HTMLInputElement>(null)

  // 미보유 모니터링 종목 추가 폼
  const [showAddForm, setShowAddForm] = useState(false)
  const [newName, setNewName] = useState('')
  const [newSymbol, setNewSymbol] = useState('')
  const [newAssetClass, setNewAssetClass] = useState(EQUITY)
  const [newAllocations, setNewAllocations] = useState<SectorWeightDraft[]>([])
  const [newTargetWeight, setNewTargetWeight] = useState('')
  const [newNote, setNewNote] = useState('')
  const [adding, setAdding] = useState(false)

  const originalAllocationsOf = (st: StockView): SectorWeightDraft[] =>
    st.sectorAllocations.flatMap(({ sector, weight }) => {
      const sectorId = sectorIdByName.get(sector.toLowerCase())
      return sectorId == null ? [] : [{ sectorId, weight: String(weight) }]
    })

  const effectiveOf = (st: StockView): StockEdit => {
    const edit = edits[st.id]
    if (!edit) {
      return {
        assetClass: st.assetClass,
        allocations: originalAllocationsOf(st),
        targetWeight: numToStr(st.targetWeight),
      }
    }
    const assetClass = validAssetClassCodes.has(edit.assetClass) ? edit.assetClass : st.assetClass
    return { assetClass, allocations: assetClass === EQUITY ? edit.allocations : [], targetWeight: edit.targetWeight }
  }

  const changedRows = useMemo(() => {
    const out: {
      stock: StockView
      next: StockEdit
      sectorChanged: boolean
      targetChanged: boolean
    }[] = []
    for (const st of stocks) {
      const next = effectiveOf(st)
      const targetChanged = next.targetWeight.trim() !== numToStr(st.targetWeight)
      const sectorChanged = !sameSectorWeights(next.allocations, originalAllocationsOf(st))
      if (next.assetClass !== st.assetClass || sectorChanged || targetChanged) {
        out.push({ stock: st, next, sectorChanged, targetChanged })
      }
    }
    return out
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stocks, edits, sectorIdByName, validAssetClassCodes])

  const isDirty = changedRows.length > 0
  const newStockDirty = !!(newName || newSymbol || newNote || newTargetWeight || newAllocations.length || newAssetClass !== EQUITY)
  useEffect(() => {
    onDirtyChange(isDirty || newStockDirty)
  }, [isDirty, newStockDirty, onDirtyChange])

  const sectorChangedRows = useMemo(() => changedRows.filter((r) => r.sectorChanged), [changedRows])
  const hasExistingSectorChange = useMemo(
    () => sectorChangedRows.some((r) => r.stock.sectorAllocations.length > 0),
    [sectorChangedRows],
  )

  // 편집 중 분류를 끝낸 행도 저장할 때까지 화면에 유지한다.
  const needsClassification = (st: StockView) => st.held && (st.assetClass === ':unassigned' ||
    (st.assetClass === EQUITY && sectorWeightSum(originalAllocationsOf(st)) < 100 - SECTOR_WEIGHT_EPSILON))
  const unclassifiedCount = data.summary.unclassifiedStockCount

  const unheldCount = useMemo(() => stocks.filter((st) => !st.held).length, [stocks])

  const filteredStocks = useMemo(() => {
    const q = query.trim().toLowerCase()
    return stocks.filter((st) => {
      const eff = effectiveOf(st)
      if (heldFilter === 'held' && !st.held) return false
      if (heldFilter === 'unheld' && st.held) return false
      if (filterAssetClass && eff.assetClass !== filterAssetClass) return false
      if (filterSector) {
        if (filterSector === UNCLASSIFIED_FILTER) {
          if (!needsClassification(st)) return false
        } else {
          if (eff.assetClass !== EQUITY || !eff.allocations.some((a) => String(a.sectorId) === filterSector)) return false
        }
      }
      if (q) {
        const hay = [st.name, st.symbol, st.note, ...st.accounts, ...st.exposures, ...st.strategyTags]
        if (!hay.some((t) => t?.toLowerCase().includes(q))) return false
      }
      return true
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stocks, edits, heldFilter, filterAssetClass, filterSector, query, sectorIdByName, validAssetClassCodes])

  const updateStockEdit = (targets: StockView[], patcher: (cur: StockEdit) => StockEdit) => {
    setEdits((prev) => {
      const next = { ...prev }
      for (const st of targets) {
        const original = originalAllocationsOf(st)
        const origTarget = numToStr(st.targetWeight)
        const cur = prev[st.id] ?? { assetClass: st.assetClass, allocations: original, targetWeight: origTarget }
        const patched = patcher(cur)
        const allocations = patched.assetClass === EQUITY ? patched.allocations : []
        if (
          patched.assetClass === st.assetClass &&
          sameSectorWeights(allocations, original) &&
          patched.targetWeight.trim() === origTarget
        ) {
          delete next[st.id]
        } else {
          next[st.id] = { ...patched, allocations }
        }
      }
      return next
    })
    setError(null)
    setNotice(null)
  }

  const toggleSelect = (id: number) => {
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const allVisibleSelected =
    filteredStocks.length > 0 && filteredStocks.every((st) => selectedIds.has(st.id))

  const toggleSelectAllVisible = () => {
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (allVisibleSelected) {
        for (const st of filteredStocks) next.delete(st.id)
      } else {
        for (const st of filteredStocks) next.add(st.id)
      }
      return next
    })
  }

  const applyBulk = () => {
    const targets = stocks.filter((st) => selectedIds.has(st.id))
    if (targets.length === 0) return
    const parsed = parseSectorWeights(bulkAllocations, sectorNameById)
    if (typeof parsed === 'string') {
      setError(parsed)
      return
    }
    updateStockEdit(targets, (cur) => ({ ...cur, assetClass: bulkAssetClass, allocations: bulkAllocations }))
    setSelectedIds(new Set())
  }

  const reset = () => {
    setEdits({})
    setReason('')
    setError(null)
    setNotice(null)
  }

  const handleSave = async () => {
    if (changedRows.length === 0) return
    setError(null)
    setNotice(null)

    const payload: StockAllocationPayload[] = []
    for (const r of changedRows) {
      if (!validAssetClassCodes.has(r.next.assetClass)) {
        setError(`${r.stock.name}에 적용할 자산군을 선택하세요.`)
        return
      }
      const item: StockAllocationPayload = { id: r.stock.id, asset_class: r.next.assetClass }
      if (r.sectorChanged) {
        const parsed = parseSectorWeights(r.next.allocations, sectorNameById)
        if (typeof parsed === 'string') {
          setError(`${r.stock.name} · ${parsed}`)
          return
        }
        item.sector_allocations = parsed
      }
      if (r.targetChanged) {
        const parsed = parseOptionalWeight(r.next.targetWeight)
        if (parsed === 'invalid') {
          setError(`${r.stock.name}: 종목 목표 비중은 0~100 사이의 숫자여야 합니다`)
          return
        }
        item.target_weight = parsed
      }
      payload.push(item)
    }

    let effectiveReason: string | undefined
    if (sectorChangedRows.length > 0) {
      const trimmed = reason.trim()
      if (trimmed) {
        effectiveReason = trimmed
      } else if (!hasExistingSectorChange) {
        effectiveReason = '초기 섹터 분류'
      } else {
        setError('기존 섹터 비중이 변경된 종목이 있어 변경 사유를 입력해야 합니다')
        reasonInputRef.current?.focus()
        return
      }
    }

    for (const item of payload) {
      if (item.sector_allocations) item.sector_change_reason = effectiveReason
    }

    setSaving(true)
    try {
      const res = await api.saveStocksAllocation(view, payload)
      setEdits({})
      setSelectedIds(new Set())
      setReason('')
      await onSaved()
      setNotice({ text: `${res.ids.length}개 종목의 분류·목표 설정을 저장했습니다.`, warnings: res.warnings })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  function resetNewStock() {
    setNewName('')
    setNewSymbol('')
    setNewAssetClass(EQUITY)
    setNewAllocations([])
    setNewTargetWeight('')
    setNewNote('')
    setShowAddForm(false)
  }

  const handleAddMonitoredStock = async (e: React.FormEvent) => {
    e.preventDefault()
    setError(null)
    setNotice(null)

    const trimmedName = newName.trim()
    if (!trimmedName) {
      setError('새 모니터링 종목의 이름을 입력하세요')
      return
    }
    const targetParsed = parseOptionalWeight(newTargetWeight)
    if (targetParsed === 'invalid') {
      setError('목표 비중은 0~100 사이의 숫자여야 합니다')
      return
    }
    const allocations = parseSectorWeights(newAllocations, sectorNameById)
    if (typeof allocations === 'string') {
      setError(allocations)
      return
    }

    setAdding(true)
    try {
      const res = await api.upsertStocks([
        {
          name: trimmedName,
          symbol: newSymbol.trim() ? newSymbol.trim().toUpperCase() : null,
          asset_class: newAssetClass,
          sector_allocations: allocations,
          target_weight: targetParsed,
          note: newNote.trim() || null,
        },
      ])
      resetNewStock()
      await onSaved()
      setNotice({ text: `모니터링 종목 '${trimmedName}'을(를) 등록했습니다.`, warnings: res.warnings })
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setAdding(false)
    }
  }

  const handleDeleteStock = async (st: StockView) => {
    if (st.held) return
    if (!window.confirm(`미보유 모니터링 종목 '${st.name}'을(를) 삭제할까요?`)) return
    setError(null)
    setNotice(null)
    setDeletingId(st.id)
    try {
      await api.deleteStocks(view, [st.id])
      setEdits((prev) => {
        if (!(st.id in prev)) return prev
        const next = { ...prev }
        delete next[st.id]
        return next
      })
      await onSaved()
      setNotice({ text: `종목 '${st.name}'을(를) 삭제했습니다.`, warnings: [] })
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setDeletingId(null)
    }
  }

  const hasFilters = Boolean(heldFilter || filterAssetClass || filterSector || query.trim())
  const feedback = (
    <>
      {error && <div className="error-banner inline-banner" role="alert">{error}</div>}
      {notice && (
        <div className="success-banner inline-banner" role="status">
          <strong>{notice.text}</strong>
          {notice.warnings.length > 0 && (
            <ul className="banner-warnings">
              {notice.warnings.map((w, i) => <li key={i}>{w}</li>)}
            </ul>
          )}
        </div>
      )}
    </>
  )

  return (
    <div ref={sectionRef}>
      <Card
        title="3. 종목 분류 · 섹터 비중 · 목표"
        sub="종목의 평가액은 섹터 비중에 따라 배분되며, 100%에서 남은 비중은 미분류로 집계됩니다."
        actions={
          <div className="editor-head-actions">
            {unclassifiedCount > 0 && (
              <button
                type="button"
                className={`button sm ${filterSector === UNCLASSIFIED_FILTER ? 'primary' : ''}`}
                onClick={() => {
                  if (filterSector === UNCLASSIFIED_FILTER) {
                    onChangeFilterSector('')
                  } else {
                    onChangeFilterAssetClass('')
                    setHeldFilter('')
                    onChangeFilterSector(UNCLASSIFIED_FILTER)
                  }
                }}
              >
                미분류 {unclassifiedCount}개
              </button>
            )}
            {unheldCount > 0 && (
              <button
                type="button"
                className={`button sm ${heldFilter === 'unheld' ? 'primary' : ''}`}
                onClick={() => setHeldFilter((cur) => (cur === 'unheld' ? '' : 'unheld'))}
              >
                미보유 {unheldCount}개
              </button>
            )}
            <button
              type="button"
              className={`button sm ${showAddForm ? 'primary' : ''}`}
              disabled={adding}
              onClick={() => {
                if (!showAddForm) setShowAddForm(true)
                else if (!newStockDirty || window.confirm('입력 중인 종목 정보를 지울까요?')) resetNewStock()
              }}
            >
              {showAddForm ? '추가 취소' : '+ 모니터링 종목 추가'}
            </button>
            {isDirty && <span className="chip strategy">{changedRows.length}건 변경됨</span>}
          </div>
        }
      >
        {hasUnsavedStrategy && (
          <div className="notice-banner" role="status">
            위 대분류 또는 섹터에 저장되지 않은 변경사항이 있습니다. 먼저 저장하면 아래 선택 목록에 반영됩니다.
          </div>
        )}

        {showAddForm && (
          <form className="bulk-bar" onSubmit={(e) => void handleAddMonitoredStock(e)}>
            <strong>모니터링 종목 추가 (보유 0)</strong>
            <input
              type="text"
              className="cell-input"
              placeholder="종목명 (필수)"
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              aria-label="새 종목명"
              required
            />
            <input
              type="text"
              className="cell-input code-input"
              placeholder="티커 (예: TSM)"
              value={newSymbol}
              onChange={(e) => setNewSymbol(e.target.value)}
              aria-label="새 종목 티커"
            />
            <select
              value={newAssetClass}
              onChange={(e) => {
                setNewAssetClass(e.target.value)
                if (e.target.value !== EQUITY) setNewAllocations([])
              }}
              aria-label="새 종목 대분류"
            >
              {assetClasses.map((a) => (
                <option key={a.code} value={a.code}>
                  {a.name}
                </option>
              ))}
            </select>
            {newAssetClass === EQUITY && (
              <SectorWeightsEditor
                label="새 종목"
                allocations={newAllocations}
                sectors={sectorNameById}
                onChange={setNewAllocations}
              />
            )}
            <span className="input-unit">
              <input
                type="number"
                step="0.1"
                min="0"
                max="100"
                className="cell-input num-input"
                placeholder="목표"
                value={newTargetWeight}
                onChange={(e) => setNewTargetWeight(e.target.value)}
                aria-label="새 종목 목표 비중"
              />
              %
            </span>
            <input
              type="text"
              className="cell-input"
              placeholder="메모 (매수 조건 등)"
              value={newNote}
              onChange={(e) => setNewNote(e.target.value)}
              aria-label="새 종목 메모"
            />
            <button type="submit" className="button sm primary" disabled={adding}>
              {adding ? '등록 중…' : '등록'}
            </button>
          </form>
        )}

        {(showAddForm || stocks.length === 0) && feedback}
        {stocks.length === 0 ? (
          <p className="empty">
            등록된 종목이 없습니다. 위에서 모니터링 종목을 추가하거나 대시보드에서 증권사 잔고 파일을 가져오세요.
          </p>
        ) : (
          <>
            <div className="filters">
              <select
                value={heldFilter}
                onChange={(e) => setHeldFilter(e.target.value as HeldFilter)}
                aria-label="보유 여부 필터"
              >
                <option value="">전체 상태</option>
                <option value="held">보유 중</option>
                <option value="unheld">미보유 모니터링</option>
              </select>
              <select
                value={filterAssetClass}
                onChange={(e) => {
                  onChangeFilterAssetClass(e.target.value)
                  if (e.target.value && e.target.value !== EQUITY) onChangeFilterSector('')
                }}
                aria-label="대분류 필터"
              >
                <option value="">전체 대분류</option>
                {assetClasses.map((a) => (
                  <option key={a.code} value={a.code}>
                    {a.name}
                  </option>
                ))}
              </select>
              <select
                value={filterSector}
                onChange={(e) => {
                  onChangeFilterSector(e.target.value)
                  if (e.target.value) onChangeFilterAssetClass(e.target.value === UNCLASSIFIED_FILTER ? '' : EQUITY)
                }}
                aria-label="섹터 필터"
              >
                <option value="">전체 섹터</option>
                <option value={UNCLASSIFIED_FILTER}>미분류 보유 종목</option>
                {sectors.map((s) => (
                  <option key={s.id} value={String(s.id)}>
                    {s.name}
                  </option>
                ))}
              </select>
              <input
                type="search"
                placeholder="종목·티커·계좌·메모·태그 검색"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                aria-label="종목 검색"
              />
              {hasFilters && (
                <button
                  type="button"
                  className="button sm"
                  onClick={() => {
                    setHeldFilter('')
                    onChangeFilterAssetClass('')
                    onChangeFilterSector('')
                    setQuery('')
                  }}
                >
                  필터 초기화
                </button>
              )}
            </div>

            {selectedIds.size > 0 && (
              <div className="bulk-bar">
                <strong>선택한 {selectedIds.size}개 종목 일괄 지정</strong>
                <select
                  value={bulkAssetClass}
                  onChange={(e) => {
                    setBulkAssetClass(e.target.value)
                    if (e.target.value !== EQUITY) setBulkAllocations([])
                  }}
                  aria-label="일괄 지정 대분류"
                >
                  {assetClasses.map((a) => (
                    <option key={a.code} value={a.code}>
                      {a.name}
                    </option>
                  ))}
                </select>
                {bulkAssetClass === EQUITY && (
                  <SectorWeightsEditor
                    label="일괄 지정"
                    allocations={bulkAllocations}
                    sectors={sectorNameById}
                    onChange={setBulkAllocations}
                  />
                )}
                <button type="button" className="button sm primary" onClick={applyBulk}>
                  분류 · 섹터 비중 적용
                </button>
                <button type="button" className="button sm" onClick={() => setSelectedIds(new Set())}>
                  선택 해제
                </button>
              </div>
            )}

            <div className="table-wrap">
              <table className="data editor-table">
                <thead>
                  <tr>
                    <th className="check-col">
                      <input
                        type="checkbox"
                        checked={allVisibleSelected}
                        onChange={toggleSelectAllVisible}
                        aria-label="표시된 종목 전체 선택"
                      />
                    </th>
                    <th>종목</th>
                    <th className="num">합산 평가액</th>
                    <th>대분류 (자산군)</th>
                    <th>섹터 비중</th>
                    <th className="num">종목 목표</th>
                    <th>변경 상태</th>
                    <th>작업</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredStocks.length === 0 ? (
                    <tr>
                      <td colSpan={8} className="empty">
                        조건에 맞는 종목이 없습니다.
                      </td>
                    </tr>
                  ) : (
                    filteredStocks.map((st) => {
                      const origTarget = numToStr(st.targetWeight)
                      const eff = effectiveOf(st)
                      const targetDirty = eff.targetWeight.trim() !== origTarget
                      const sectorDirty = !sameSectorWeights(eff.allocations, originalAllocationsOf(st))
                      const rowDirty = eff.assetClass !== st.assetClass || sectorDirty || targetDirty
                      const isUnclassified = needsClassification(st)

                      return (
                        <tr
                          key={st.id}
                          className={rowDirty ? 'row-dirty' : isUnclassified ? 'row-unclassified' : undefined}
                        >
                          <td className="check-col">
                            <input
                              type="checkbox"
                              checked={selectedIds.has(st.id)}
                              onChange={() => toggleSelect(st.id)}
                              aria-label={`${st.name} 선택`}
                            />
                          </td>
                          <td className="name-cell">
                            <span className="name">{st.name}</span>
                            <small>
                              {st.symbol ?? '티커 없음'} ·{' '}
                              {st.held
                                ? st.accounts.length > 0
                                  ? st.accounts.join(', ')
                                  : `보유 ${st.holdingCount}건 (계좌 미지정)`
                                : '미보유 모니터링'}
                            </small>
                          </td>
                          <td className="num nowrap">
                            {st.held ? (
                              <div className="ref-metric">
                                <span className="strong">{fmtKrw(st.valueKrw)}</span>
                                <span className="muted">{fmtPct(st.weight)}</span>
                              </div>
                            ) : (
                              <span className="chip strategy">미보유</span>
                            )}
                          </td>
                          <td>
                            <select
                              className="cell-select"
                              value={eff.assetClass}
                              onChange={(e) =>
                                updateStockEdit([st], (cur) => ({
                                  ...cur,
                                  assetClass: e.target.value,
                                  allocations: e.target.value === EQUITY ? cur.allocations : [],
                                }))
                              }
                              aria-label={`${st.name} 대분류`}
                            >
                              {!validAssetClassCodes.has(eff.assetClass) &&
                                <option disabled value={eff.assetClass}>미분류 자산</option>}
                              {assetClasses.map((a) => (
                                <option key={a.code} value={a.code}>
                                  {a.name}
                                </option>
                              ))}
                            </select>
                          </td>
                          <td>
                            {eff.assetClass === EQUITY ? (
                              <SectorWeightsEditor
                                label={st.name}
                                allocations={eff.allocations}
                                sectors={sectorNameById}
                                onChange={(allocations) => updateStockEdit([st], (cur) => ({ ...cur, allocations }))}
                              />
                            ) : (
                              <span className="muted">—</span>
                            )}
                          </td>
                          <td className="num">
                            <span className="input-unit">
                              <input
                                type="number"
                                step="0.1"
                                min="0"
                                max="100"
                                className="cell-input num-input"
                                value={eff.targetWeight}
                                placeholder="—"
                                onChange={(e) =>
                                  updateStockEdit([st], (cur) => ({ ...cur, targetWeight: e.target.value }))
                                }
                                aria-label={`${st.name} 목표 비중`}
                              />
                              %
                            </span>
                          </td>
                          <td className="change-col">
                            {rowDirty ? (
                              <div className="change-summary">
                                <span className="chip strategy">변경됨</span>
                                {eff.assetClass !== st.assetClass && (
                                  <small>
                                    {assetClassNameByCode.get(st.assetClass) ?? st.assetClassName} →{' '}
                                    {assetClassNameByCode.get(eff.assetClass) ?? eff.assetClass}
                                  </small>
                                )}
                                {sectorDirty && <small>이전 {fmtSectorAllocations(st.sectorAllocations)}</small>}
                                {targetDirty && (
                                  <small>
                                    목표 {origTarget ? `${origTarget}%` : '없음'} →{' '}
                                    {eff.targetWeight.trim() ? `${eff.targetWeight.trim()}%` : '없음'}
                                  </small>
                                )}
                              </div>
                            ) : isUnclassified ? (
                              <span className="unclassified-badge">
                                <LevelBadge level="WARNING" />
                                <span>미분류</span>
                              </span>
                            ) : (
                              <span className="muted">—</span>
                            )}
                          </td>
                          <td className="nowrap">
                            <button
                              type="button"
                              className="button sm danger"
                              disabled={st.held || deletingId === st.id}
                              title={st.held ? '보유 주식이 0일 때만 삭제할 수 있습니다' : '모니터링 종목 삭제'}
                              onClick={() => void handleDeleteStock(st)}
                            >
                              {deletingId === st.id ? '삭제 중…' : '삭제'}
                            </button>
                          </td>
                        </tr>
                      )
                    })
                  )}
                </tbody>
              </table>
            </div>

            {!showAddForm && feedback}

            <div className="save-bar holding-save-bar">
              <div className="save-bar-info">
                {sectorChangedRows.length > 0 ? (
                  <div className="reason-field">
                    <label htmlFor="sector-change-reason">
                      섹터 비중 변경 사유 {hasExistingSectorChange ? '(필수)' : '(선택 · 기본: 초기 섹터 분류)'}
                    </label>
                    <input
                      ref={reasonInputRef}
                      id="sector-change-reason"
                      type="text"
                      className="cell-input reason-input"
                      value={reason}
                      onChange={(e) => {
                        setReason(e.target.value)
                        setError(null)
                      }}
                      placeholder={
                        hasExistingSectorChange
                          ? '예: 사업 구조 변경, 자산배분 재조정'
                          : '초기 섹터 분류 (비워두면 자동 입력)'
                      }
                    />
                  </div>
                ) : (
                  <span className="muted">
                    표시 {filteredStocks.length} / 전체 {stocks.length}개 종목
                    {isDirty && ` · ${changedRows.length}건 변경됨`}
                  </span>
                )}
              </div>
              <div className="save-bar-actions">
                <button type="button" className="button" onClick={reset} disabled={!isDirty || saving}>
                  되돌리기
                </button>
                <button
                  type="button"
                  className="button primary"
                  onClick={() => void handleSave()}
                  disabled={!isDirty || saving}
                >
                  {saving ? '저장 중…' : isDirty ? `종목 설정 저장 (${changedRows.length}건)` : '종목 설정 저장'}
                </button>
              </div>
            </div>
          </>
        )}
      </Card>
    </div>
  )
}

/* ───────────── 설정 화면 껍데기 (탭 구조) ───────────── */

export function SettingsPage({
  data,
  view,
  memberIds,
  initialSectorId,
  onSaved,
  onDirtyChange,
  initialTab,
  familyAdmin,
  systemAdmin,
}: {
  data: Dashboard
  view: PortfolioView
  memberIds: number[]
  initialSectorId: string | null
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
  initialTab: string | null
  familyAdmin: boolean
  systemAdmin: boolean
}) {
  const canManageStocks = familyAdmin || systemAdmin
  const tabs = SETTINGS_TABS.filter(tab => canManageStocks || tab.id !== 'tickers')
  const [selectedTab, setActiveTab] = useState<SettingsTabId>(() =>
    tabs.find(tab => tab.id === initialTab)?.id ?? 'allocation')
  const activeTab = selectedTab === 'tickers' && !canManageStocks ? 'allocation' : selectedTab
  function selectTab(tab: SettingsTabId) {
    setActiveTab(tab)
    if (tab === 'integrations') setVisitedIntegrations(true)
    if (tab === 'tickers') setVisitedTickers(true)
    window.history.replaceState(null, '', `#settings?tab=${tab}`)
  }
  const [strategyVersion, setStrategyVersion] = useState(0)
  const [dirtyPhilosophy, setDirtyPhilosophy] = useState(false)
  const [dirtyAc, setDirtyAc] = useState(false)
  const [dirtySec, setDirtySec] = useState(false)
  const [visitedIntegrations, setVisitedIntegrations] = useState(activeTab === 'integrations')
  const [visitedTickers, setVisitedTickers] = useState(activeTab === 'tickers')
  const [dirtyTickers, setDirtyTickers] = useState(false)
  const [busyTickers, setBusyTickers] = useState(false)
  const [stockView, setStockView] = useState<{ tab: StockTab; masterId?: number }>({ tab: systemAdmin ? 'masters' : 'personal' })
  const stockTab = !systemAdmin ? 'personal' : !familyAdmin && stockView.tab === 'personal' ? 'masters' : stockView.tab
  function selectStockTab(tab: StockTab, masterId?: number) {
    if (busyTickers) return
    if (tab !== stockTab) {
      if (dirtyTickers && !window.confirm('저장하지 않은 변경사항을 버리고 이동할까요?')) return
      setStockView({ tab, masterId })
    }
    if (activeTab !== 'tickers') selectTab('tickers')
  }
  const [dirtyIntegrations, setDirtyIntegrations] = useState(false)
  const [dirtyStocks, setDirtyStocks] = useState(false)
  const [filterAssetClass, setFilterAssetClass] = useState('')
  const [filterSector, setFilterSector] = useState(initialSectorId === 'unclassified' ? UNCLASSIFIED_FILTER : '')
  const stocksSectionRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (initialSectorId !== 'unclassified') return
    const frame = requestAnimationFrame(() => stocksSectionRef.current?.scrollIntoView({ block: 'start' }))
    return () => cancelAnimationFrame(frame)
  }, [initialSectorId])

  useEffect(() => {
    onDirtyChange(dirtyAc || dirtySec || dirtyStocks || dirtyIntegrations || dirtyPhilosophy || (canManageStocks && dirtyTickers))
  }, [canManageStocks, dirtyAc, dirtySec, dirtyStocks, dirtyIntegrations, dirtyPhilosophy, dirtyTickers, onDirtyChange])

  useEffect(() => {
    if (filterAssetClass && !data.strategy.assetClasses.some((a) => a.code === filterAssetClass)) {
      setFilterAssetClass('')
    }
  }, [filterAssetClass, data.strategy.assetClasses])

  useEffect(() => {
    if (
      filterSector &&
      filterSector !== UNCLASSIFIED_FILTER &&
      !data.strategy.sectors.some((s) => String(s.id) === filterSector)
    ) {
      setFilterSector('')
    }
  }, [filterSector, data.strategy.sectors])

  const jumpToAssetClass = (code: string) => {
    setFilterAssetClass(code)
    setFilterSector('')
    stocksSectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }

  const jumpToSector = (sectorId: number) => {
    setFilterAssetClass(EQUITY)
    setFilterSector(String(sectorId))
    stocksSectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }

  async function afterCopy() {
    await onSaved()
    setStrategyVersion(version => version + 1)
  }

  return (
    <div className="settings-page">
      {view === 'combined' && <p className="settings-scope">내 분류와 목표는 개인·가족 화면에 함께 적용됩니다. 가족이 보유한 종목을 분류해도 내 관심종목에는 추가되지 않습니다. 계좌 연동과 엑셀 가져오기는 내 계좌에만 적용됩니다.</p>}
      <div className="tabs" role="tablist" aria-label="설정 탭">
        {tabs.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            id={`tab-${tab.id}`}
            aria-selected={activeTab === tab.id}
            aria-controls={`panel-${tab.id}`}
            className={`tab-btn ${activeTab === tab.id ? 'active' : ''}`}
            onClick={() => selectTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      <div hidden={activeTab !== 'allocation'}>
        <div key={strategyVersion} role="tabpanel" id="panel-allocation" aria-labelledby="tab-allocation" className="settings-panel">
          <AssetClassEditor
            data={data}
            onSaved={onSaved}
            onDirtyChange={setDirtyAc}
            onFilterHoldings={jumpToAssetClass}
          />
          <SectorEditor
            data={data}
            view={view}
            initialSectorId={initialSectorId === 'unclassified' ? null : initialSectorId}
            onSaved={onSaved}
            onDirtyChange={setDirtySec}
            onFilterHoldingsBySector={jumpToSector}
          />
          <StockAllocationEditor
            data={data}
            view={view}
            hasUnsavedStrategy={dirtyAc || dirtySec}
            filterAssetClass={filterAssetClass}
            filterSector={filterSector}
            onChangeFilterAssetClass={setFilterAssetClass}
            onChangeFilterSector={setFilterSector}
            onSaved={onSaved}
            onDirtyChange={setDirtyStocks}
            sectionRef={stocksSectionRef}
          />
          {activeTab === 'allocation' && <FamilyClassifications
            data={data} dirty={dirtyAc || dirtySec || dirtyStocks} onSaved={onSaved} />}
        </div>
      </div>
      <div hidden={activeTab !== 'philosophy'} role="tabpanel" id="panel-philosophy" aria-labelledby="tab-philosophy">
        <div className="settings-panel">
          <PhilosophyEditor key={strategyVersion} settings={data.summary.settings} onSaved={onSaved} onDirtyChange={setDirtyPhilosophy} />
          {activeTab === 'philosophy' && <StrategyTemplates key={memberIds.join(',')} hasFamily={memberIds.length > 1}
            hasNotes={!!data.summary.settings.notes.trim()} dirty={dirtyAc || dirtySec || dirtyStocks || dirtyPhilosophy}
            onCopied={afterCopy} />}
        </div>
      </div>
      <div hidden={activeTab !== 'import'} role="tabpanel" id="panel-import" aria-labelledby="tab-import">
        <HoldingsImport onSaved={onSaved} onManageStocks={familyAdmin ? () => selectStockTab('personal') : undefined} />
      </div>
      {visitedIntegrations && <div hidden={activeTab !== 'integrations'} role="tabpanel" id="panel-integrations" aria-labelledby="tab-integrations">
        <Integrations onDirtyChange={setDirtyIntegrations} onSaved={onSaved} />
      </div>}
      {canManageStocks && visitedTickers && <div hidden={activeTab !== 'tickers'} role="tabpanel" id="panel-tickers" aria-labelledby="tab-tickers">
        <Card title="종목 관리" sub={STOCK_TABS[stockTab].sub} actions={systemAdmin &&
          <div className="toggle stock-tabs" role="group" aria-label="종목 관리 범위">
            {(Object.keys(STOCK_TABS) as StockTab[]).filter(tab => familyAdmin || tab !== 'personal').map(tab =>
              <button type="button" key={tab} aria-pressed={stockTab === tab} disabled={busyTickers}
                onClick={() => selectStockTab(tab)}>{STOCK_TABS[tab].title}</button>)}
          </div>}>
          {stockTab === 'personal'
            ? <StockTickers active={activeTab === 'tickers'} assetClasses={data.strategy.assetClasses} systemAdmin={systemAdmin}
                onDirtyChange={setDirtyTickers} onBusyChange={setBusyTickers} onSaved={onSaved} />
            : <StockCatalogEditor key={stockTab} tab={stockTab} active={activeTab === 'tickers'} initialMasterId={stockView.masterId}
                onShowAliases={id => selectStockTab('aliases', id)} onDirtyChange={setDirtyTickers} onBusyChange={setBusyTickers} onSaved={onSaved} />}
        </Card>
      </div>}
      {activeTab === 'mcp' && <div role="tabpanel" id="panel-mcp" aria-labelledby="tab-mcp">
        <McpToken key={memberIds.join(',')} />
      </div>}
    </div>
  )
}
