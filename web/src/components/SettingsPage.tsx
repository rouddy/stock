import { useEffect, useMemo, useRef, useState } from 'react'
import {
  api,
  type AssetClassConfig,
  type Dashboard,
  type HoldingAllocationPayload,
  type HoldingView,
  type SectorConfig,
} from '../api'
import { fmtKrw, fmtPct, fmtPp } from '../format'
import { Card } from './Cards'
import { SegmentedBar } from './Charts'
import { LevelBadge, StatusBadge } from './StatusBadge'
import { TipRows } from './Tooltip'

const EQUITY = 'equity'
const CODE_RE = /^[a-z0-9_]+$/
const UNCLASSIFIED_FILTER = '__unclassified__'

type SettingsTabId = 'allocation'

const SETTINGS_TABS: { id: SettingsTabId; label: string }[] = [{ id: 'allocation', label: '자산배분' }]

function slotOf(index: number): number {
  return index < 8 ? index + 1 : 8
}

function stockKey(h: HoldingView): string {
  return h.symbol ? `symbol:${h.symbol.toUpperCase()}` : `name:${h.name.trim().toLowerCase()}`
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
    for (const h of data.holdings) {
      map.set(h.assetClass, (map.get(h.assetClass) ?? 0) + 1)
    }
    return map
  }, [data.holdings])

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
      sub={`현금·채권·현물(금)·주식 위험자산 등 대분류와 가족 전체 대비 목표 비중을 편집합니다 · 허용 범위 미입력 시 기본값(±${defaultBand}%p) 적용`}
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
    targetWeight: String(s.targetWeight),
    maxWeight: numToStr(s.maxWeight),
    tolerancePp: numToStr(s.tolerancePp),
  }))
}

function SectorEditor({
  data,
  onSaved,
  onDirtyChange,
  onFilterHoldingsBySector,
}: {
  data: Dashboard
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
  dirtyRef.current = isDirty
  const forceSyncRef = useRef(false)
  useEffect(() => {
    if (forceSyncRef.current || !dirtyRef.current) {
      forceSyncRef.current = false
      setRows(toSectorDrafts(serverItems))
      setDeletedItems([])
    }
  }, [serverItems])

  const viewById = useMemo(() => new Map(data.summary.sectors.map((s) => [s.id, s])), [data.summary.sectors])

  // 각 섹터에 속한 실제 보유 행 수 (계좌별 행 기준)
  const countBySectorId = useMemo(() => {
    const idByName = new Map(serverItems.map((s) => [s.name.toLowerCase(), s.id]))
    const map = new Map<number, number>()
    for (const h of data.holdings) {
      if (h.assetClass !== EQUITY || !h.sector) continue
      const sid = idByName.get(h.sector.toLowerCase())
      if (sid != null) map.set(sid, (map.get(sid) ?? 0) + 1)
    }
    return map
  }, [data.holdings, serverItems])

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
      { key: `new-${seq}`, id: null, name: '', description: '', targetWeight: '0', maxWeight: '', tolerancePp: '' },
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
      upsert.push({
        id: r.id,
        name,
        description: r.description.trim(),
        target_weight: tw,
        max_weight: maxW,
        tolerance_pp: tol,
        sort_order: i + 1,
      })
    }

    setSaving(true)
    try {
      const res = await api.saveSectors({ upsert, delete_ids: deletedItems.map((d) => d.id) })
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
      sub={`${equityName}(목표 ${fmtPct(equityTarget, 0)}) 내부의 주 섹터와 비중을 편집합니다 · 섹터명을 변경해도 소속 종목은 그대로 유지됩니다`}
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
        <p className="empty">등록된 섹터가 없습니다. '+ 섹터 추가' 버튼으로 주 섹터를 만들어 보세요.</p>
      ) : (
        <div className="table-wrap">
          <table className="data editor-table">
            <thead>
              <tr>
                <th>순서</th>
                <th>섹터명</th>
                <th>설명</th>
                <th className="num">목표 비중</th>
                <th className="num">가족 전체</th>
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

/* ───────────── 3. 종목별 대분류 · 섹터 지정 ───────────── */

interface HoldingEdit {
  assetClass: string
  sectorId: number | null
}

function HoldingAllocationEditor({
  data,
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
  const holdings = data.holdings

  const sectorIdByName = useMemo(() => new Map(sectors.map((s) => [s.name.toLowerCase(), s.id])), [sectors])
  const sectorNameById = useMemo(() => new Map(sectors.map((s) => [s.id, s.name])), [sectors])
  const assetClassNameByCode = useMemo(() => new Map(assetClasses.map((a) => [a.code, a.name])), [assetClasses])
  const validAssetClassCodes = useMemo(() => new Set(assetClasses.map((a) => a.code)), [assetClasses])

  const [edits, setEdits] = useState<Record<number, HoldingEdit>>({})
  const [query, setQuery] = useState('')
  const [syncSameStock, setSyncSameStock] = useState(true)
  const [selectedIds, setSelectedIds] = useState<Set<number>>(() => new Set())
  const [bulkAssetClass, setBulkAssetClass] = useState(EQUITY)
  const [bulkSectorId, setBulkSectorId] = useState<string>('')
  const [reason, setReason] = useState('')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ text: string; warnings: string[] } | null>(null)
  const reasonInputRef = useRef<HTMLInputElement>(null)

  const origSectorIdOf = (h: HoldingView): number | null =>
    h.sector ? (sectorIdByName.get(h.sector.toLowerCase()) ?? null) : null

  const effectiveOf = (h: HoldingView): HoldingEdit => {
    const edit = edits[h.id]
    if (!edit) {
      return { assetClass: h.assetClass, sectorId: origSectorIdOf(h) }
    }
    const assetClass = validAssetClassCodes.has(edit.assetClass) ? edit.assetClass : h.assetClass
    const sectorId =
      assetClass === EQUITY && edit.sectorId != null && sectorNameById.has(edit.sectorId) ? edit.sectorId : null
    return { assetClass, sectorId }
  }

  const changedRows = useMemo(() => {
    const out: {
      holding: HoldingView
      origAssetClass: string
      origSectorId: number | null
      nextAssetClass: string
      nextSectorId: number | null
      sectorChanged: boolean
    }[] = []
    for (const h of holdings) {
      const origSectorId = origSectorIdOf(h)
      const next = effectiveOf(h)
      if (next.assetClass !== h.assetClass || next.sectorId !== origSectorId) {
        out.push({
          holding: h,
          origAssetClass: h.assetClass,
          origSectorId,
          nextAssetClass: next.assetClass,
          nextSectorId: next.sectorId,
          sectorChanged: origSectorId !== next.sectorId,
        })
      }
    }
    return out
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [holdings, edits, sectorIdByName, sectorNameById, validAssetClassCodes])

  const isDirty = changedRows.length > 0
  useEffect(() => {
    onDirtyChange(isDirty)
  }, [isDirty, onDirtyChange])

  const sectorChangedRows = useMemo(() => changedRows.filter((r) => r.sectorChanged), [changedRows])
  const hasExistingSectorChange = useMemo(
    () => sectorChangedRows.some((r) => r.origSectorId != null),
    [sectorChangedRows],
  )

  const unclassifiedCount = useMemo(
    () =>
      holdings.filter((h) => {
        const eff = effectiveOf(h)
        return eff.assetClass === EQUITY && eff.sectorId == null
      }).length,
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [holdings, edits, sectorIdByName, sectorNameById, validAssetClassCodes],
  )

  const filteredHoldings = useMemo(() => {
    const q = query.trim().toLowerCase()
    return holdings.filter((h) => {
      const eff = effectiveOf(h)
      if (filterAssetClass && eff.assetClass !== filterAssetClass) return false
      if (filterSector) {
        if (filterSector === UNCLASSIFIED_FILTER) {
          if (eff.assetClass !== EQUITY || eff.sectorId != null) return false
        } else {
          if (eff.assetClass !== EQUITY || String(eff.sectorId ?? '') !== filterSector) return false
        }
      }
      if (q) {
        const hay = [h.name, h.symbol, h.account, h.owner, h.note]
        if (!hay.some((t) => t?.toLowerCase().includes(q))) return false
      }
      return true
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [holdings, edits, filterAssetClass, filterSector, query, sectorIdByName, sectorNameById, validAssetClassCodes])

  const setHoldingAllocation = (targets: HoldingView[], nextAssetClass: string, nextSectorId: number | null) => {
    const normalizedSectorId = nextAssetClass === EQUITY ? nextSectorId : null
    setEdits((prev) => {
      const next = { ...prev }
      for (const h of targets) {
        const origSecId = origSectorIdOf(h)
        if (nextAssetClass === h.assetClass && normalizedSectorId === origSecId) {
          delete next[h.id]
        } else {
          next[h.id] = { assetClass: nextAssetClass, sectorId: normalizedSectorId }
        }
      }
      return next
    })
    setError(null)
    setNotice(null)
  }

  const handleRowAssetClassChange = (h: HoldingView, nextAc: string) => {
    const targets = syncSameStock ? holdings.filter((x) => stockKey(x) === stockKey(h)) : [h]
    const current = effectiveOf(h)
    const nextSec = nextAc === EQUITY ? current.sectorId : null
    setHoldingAllocation(targets, nextAc, nextSec)
  }

  const handleRowSectorChange = (h: HoldingView, rawSectorId: string) => {
    const targets = syncSameStock ? holdings.filter((x) => stockKey(x) === stockKey(h)) : [h]
    const nextSec = rawSectorId ? Number(rawSectorId) : null
    setHoldingAllocation(targets, EQUITY, nextSec)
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
    filteredHoldings.length > 0 && filteredHoldings.every((h) => selectedIds.has(h.id))

  const toggleSelectAllVisible = () => {
    setSelectedIds((prev) => {
      const next = new Set(prev)
      if (allVisibleSelected) {
        for (const h of filteredHoldings) next.delete(h.id)
      } else {
        for (const h of filteredHoldings) next.add(h.id)
      }
      return next
    })
  }

  const applyBulk = () => {
    const targets = holdings.filter((h) => selectedIds.has(h.id))
    if (targets.length === 0) return
    const secId = bulkAssetClass === EQUITY && bulkSectorId ? Number(bulkSectorId) : null
    setHoldingAllocation(targets, bulkAssetClass, secId)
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

    let effectiveReason: string | undefined
    if (sectorChangedRows.length > 0) {
      const trimmed = reason.trim()
      if (trimmed) {
        effectiveReason = trimmed
      } else if (!hasExistingSectorChange) {
        effectiveReason = '초기 섹터 분류'
      } else {
        setError('기존 주 섹터가 변경된 종목이 있어 변경 사유를 입력해야 합니다')
        reasonInputRef.current?.focus()
        return
      }
    }

    const payload: HoldingAllocationPayload[] = changedRows.map((r) => ({
      id: r.holding.id,
      asset_class: r.nextAssetClass,
      sector: r.nextAssetClass === EQUITY && r.nextSectorId != null ? (sectorNameById.get(r.nextSectorId) ?? null) : null,
      ...(r.sectorChanged && effectiveReason ? { sector_change_reason: effectiveReason } : {}),
    }))

    setSaving(true)
    try {
      const res = await api.saveHoldingsAllocation(payload)
      setEdits({})
      setSelectedIds(new Set())
      setReason('')
      await onSaved()
      setNotice({ text: `${res.ids.length}개 종목의 배분 설정을 저장했습니다.`, warnings: res.warnings })
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  const hasFilters = Boolean(filterAssetClass || filterSector || query.trim())

  return (
    <div ref={sectionRef}>
      <Card
        title="3. 종목별 대분류 · 섹터 지정"
        sub="각 보유 종목이 어느 대분류와 주 섹터에 포함될지 설정합니다 · 주 섹터는 주식 위험자산(equity) 종목에만 적용됩니다"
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
                    onChangeFilterAssetClass(EQUITY)
                    onChangeFilterSector(UNCLASSIFIED_FILTER)
                  }
                }}
              >
                미분류 {unclassifiedCount}개
              </button>
            )}
            {isDirty && <span className="chip strategy">{changedRows.length}건 변경됨</span>}
          </div>
        }
      >
        {hasUnsavedStrategy && (
          <div className="notice-banner" role="status">
            위 대분류 또는 섹터에 저장되지 않은 변경사항이 있습니다. 먼저 저장하면 아래 선택 목록에 반영됩니다.
          </div>
        )}

        {holdings.length === 0 ? (
          <p className="empty">
            보유 종목이 없습니다. 대시보드에서 엑셀(.xlsx)을 가져오거나 종목을 등록한 뒤 여기서 대분류와 섹터를 지정할 수 있습니다.
          </p>
        ) : (
          <>
            <div className="filters">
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
                  if (e.target.value) onChangeFilterAssetClass(EQUITY)
                }}
                aria-label="주 섹터 필터"
              >
                <option value="">전체 섹터</option>
                <option value={UNCLASSIFIED_FILTER}>미분류 (위험자산)</option>
                {sectors.map((s) => (
                  <option key={s.id} value={String(s.id)}>
                    {s.name}
                  </option>
                ))}
              </select>
              <input
                type="search"
                placeholder="종목·티커·계좌·소유자 검색"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                aria-label="종목 검색"
              />
              {hasFilters && (
                <button
                  type="button"
                  className="button sm"
                  onClick={() => {
                    onChangeFilterAssetClass('')
                    onChangeFilterSector('')
                    setQuery('')
                  }}
                >
                  필터 초기화
                </button>
              )}
              <label className="check-inline">
                <input
                  type="checkbox"
                  checked={syncSameStock}
                  onChange={(e) => setSyncSameStock(e.target.checked)}
                />
                <span>같은 종목 계좌 함께 변경</span>
              </label>
            </div>

            {selectedIds.size > 0 && (
              <div className="bulk-bar">
                <strong>선택한 {selectedIds.size}개 종목 일괄 지정</strong>
                <select
                  value={bulkAssetClass}
                  onChange={(e) => {
                    setBulkAssetClass(e.target.value)
                    if (e.target.value !== EQUITY) setBulkSectorId('')
                  }}
                  aria-label="일괄 지정 대분류"
                >
                  {assetClasses.map((a) => (
                    <option key={a.code} value={a.code}>
                      {a.name}
                    </option>
                  ))}
                </select>
                <select
                  value={bulkAssetClass === EQUITY ? bulkSectorId : ''}
                  onChange={(e) => setBulkSectorId(e.target.value)}
                  disabled={bulkAssetClass !== EQUITY}
                  aria-label="일괄 지정 주 섹터"
                >
                  {bulkAssetClass === EQUITY ? (
                    <>
                      <option value="">미분류</option>
                      {sectors.map((s) => (
                        <option key={s.id} value={String(s.id)}>
                          {s.name}
                        </option>
                      ))}
                    </>
                  ) : (
                    <option value="">— (위험자산만 적용)</option>
                  )}
                </select>
                <button type="button" className="button sm primary" onClick={applyBulk}>
                  적용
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
                    <th className="num">원화 평가액</th>
                    <th>대분류 (자산군)</th>
                    <th>주 섹터</th>
                    <th>변경 상태</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredHoldings.length === 0 ? (
                    <tr>
                      <td colSpan={6} className="empty">
                        조건에 맞는 종목이 없습니다.
                      </td>
                    </tr>
                  ) : (
                    filteredHoldings.map((h) => {
                      const origSecId = origSectorIdOf(h)
                      const eff = effectiveOf(h)
                      const rowDirty = eff.assetClass !== h.assetClass || eff.sectorId !== origSecId
                      const isUnclassified = eff.assetClass === EQUITY && eff.sectorId == null
                      const origSecLabel = origSecId != null ? (sectorNameById.get(origSecId) ?? h.sector ?? '미분류') : '미분류'
                      const nextSecLabel = eff.sectorId != null ? (sectorNameById.get(eff.sectorId) ?? '미분류') : '미분류'

                      return (
                        <tr
                          key={h.id}
                          className={rowDirty ? 'row-dirty' : isUnclassified ? 'row-unclassified' : undefined}
                        >
                          <td className="check-col">
                            <input
                              type="checkbox"
                              checked={selectedIds.has(h.id)}
                              onChange={() => toggleSelect(h.id)}
                              aria-label={`${h.name} 선택`}
                            />
                          </td>
                          <td className="name-cell">
                            <span className="name">{h.name}</span>
                            <small>
                              {h.symbol ?? '티커 없음'} · {h.account ?? '계좌 미지정'} · {h.owner}
                            </small>
                          </td>
                          <td className="num nowrap">
                            <div className="ref-metric">
                              <span className="strong">{fmtKrw(h.valueKrw)}</span>
                              <span className="muted">{fmtPct(h.weight)}</span>
                            </div>
                          </td>
                          <td>
                            <select
                              className="cell-select"
                              value={eff.assetClass}
                              onChange={(e) => handleRowAssetClassChange(h, e.target.value)}
                              aria-label={`${h.name} 대분류`}
                            >
                              {assetClasses.map((a) => (
                                <option key={a.code} value={a.code}>
                                  {a.name}
                                </option>
                              ))}
                            </select>
                          </td>
                          <td>
                            {eff.assetClass === EQUITY ? (
                              <select
                                className="cell-select sector-select"
                                value={eff.sectorId != null ? String(eff.sectorId) : ''}
                                onChange={(e) => handleRowSectorChange(h, e.target.value)}
                                aria-label={`${h.name} 주 섹터`}
                              >
                                <option value="">미분류</option>
                                {sectors.map((s) => (
                                  <option key={s.id} value={String(s.id)}>
                                    {s.name}
                                  </option>
                                ))}
                              </select>
                            ) : (
                              <select className="cell-select sector-select" value="" disabled aria-label="주 섹터 해당 없음">
                                <option value="">— (위험자산만 적용)</option>
                              </select>
                            )}
                          </td>
                          <td className="change-col">
                            {rowDirty ? (
                              <div className="change-summary">
                                <span className="chip strategy">변경됨</span>
                                {eff.assetClass !== h.assetClass && (
                                  <small>
                                    {assetClassNameByCode.get(h.assetClass) ?? h.assetClassName} →{' '}
                                    {assetClassNameByCode.get(eff.assetClass) ?? eff.assetClass}
                                  </small>
                                )}
                                {origSecId !== eff.sectorId && (
                                  <small>
                                    {origSecLabel} → {eff.assetClass === EQUITY ? nextSecLabel : '없음'}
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
                        </tr>
                      )
                    })
                  )}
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

            <div className="save-bar holding-save-bar">
              <div className="save-bar-info">
                {sectorChangedRows.length > 0 ? (
                  <div className="reason-field">
                    <label htmlFor="sector-change-reason">
                      섹터 변경 사유 {hasExistingSectorChange ? '(필수)' : '(선택 · 기본: 초기 섹터 분류)'}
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
                    표시 {filteredHoldings.length} / 전체 {holdings.length}개 종목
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
                  {saving ? '저장 중…' : isDirty ? `종목 배분 저장 (${changedRows.length}건)` : '종목 배분 저장'}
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
  onSaved,
  onDirtyChange,
}: {
  data: Dashboard
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
}) {
  const [activeTab, setActiveTab] = useState<SettingsTabId>('allocation')
  const [dirtyAc, setDirtyAc] = useState(false)
  const [dirtySec, setDirtySec] = useState(false)
  const [dirtyHoldings, setDirtyHoldings] = useState(false)
  const [filterAssetClass, setFilterAssetClass] = useState('')
  const [filterSector, setFilterSector] = useState('')
  const holdingsSectionRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    onDirtyChange(dirtyAc || dirtySec || dirtyHoldings)
  }, [dirtyAc, dirtySec, dirtyHoldings, onDirtyChange])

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
    holdingsSectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }

  const jumpToSector = (sectorId: number) => {
    setFilterAssetClass(EQUITY)
    setFilterSector(String(sectorId))
    holdingsSectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }

  return (
    <div className="settings-page">
      <div className="settings-tabs" role="tablist" aria-label="설정 탭">
        {SETTINGS_TABS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            id={`tab-${tab.id}`}
            aria-selected={activeTab === tab.id}
            aria-controls={`panel-${tab.id}`}
            className={`tab-btn ${activeTab === tab.id ? 'active' : ''}`}
            onClick={() => setActiveTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {activeTab === 'allocation' && (
        <div role="tabpanel" id="panel-allocation" aria-labelledby="tab-allocation" className="settings-panel">
          <AssetClassEditor
            data={data}
            onSaved={onSaved}
            onDirtyChange={setDirtyAc}
            onFilterHoldings={jumpToAssetClass}
          />
          <SectorEditor
            data={data}
            onSaved={onSaved}
            onDirtyChange={setDirtySec}
            onFilterHoldingsBySector={jumpToSector}
          />
          <HoldingAllocationEditor
            data={data}
            hasUnsavedStrategy={dirtyAc || dirtySec}
            filterAssetClass={filterAssetClass}
            filterSector={filterSector}
            onChangeFilterAssetClass={setFilterAssetClass}
            onChangeFilterSector={setFilterSector}
            onSaved={onSaved}
            onDirtyChange={setDirtyHoldings}
            sectionRef={holdingsSectionRef}
          />
        </div>
      )}
    </div>
  )
}
