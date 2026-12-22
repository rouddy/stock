import { useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import type { Status } from '../api'
import { fmtPct, niceMax } from '../format'
import { StatusBadge } from './StatusBadge'
import { useTip } from './Tooltip'

function useElementWidth<T extends HTMLElement>() {
  const ref = useRef<T>(null)
  const [width, setWidth] = useState(0)
  useLayoutEffect(() => {
    const el = ref.current
    if (!el) return
    setWidth(el.getBoundingClientRect().width)
    const ro = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width))
    ro.observe(el)
    return () => ro.disconnect()
  }, [])
  return [ref, width] as const
}

// 대략적인 라벨 폭 (12px semibold, 숫자 위주)
const labelWidth = (text: string) => text.length * 7.4 + 16

/* ───────────── 분할 막대: 하나의 전체를 여러 부분으로 ───────────── */

export interface Segment {
  key: string
  name: string
  value: number // %
  /** 범주색 슬롯 1~8 (자산군 순서로 고정) */
  slot: number
  tip: ReactNode
}

export function SegmentLegend({ items }: { items: { key: string; name: string; slot: number }[] }) {
  return (
    <ul className="legend">
      {items.map((i) => (
        <li key={i.key}>
          <span className="swatch" style={{ background: `var(--series-${i.slot})` }} />
          {i.name}
        </li>
      ))}
    </ul>
  )
}

export function SegmentedBar({ label, segments }: { label: string; segments: Segment[] }) {
  const tip = useTip()
  const [ref, width] = useElementWidth<HTMLDivElement>()
  const visible = segments.filter((s) => s.value > 0)
  const total = visible.reduce((sum, s) => sum + s.value, 0)
  const usable = width - Math.max(0, visible.length - 1) * 2
  return (
    <div className="seg-row">
      <span className="seg-label">{label}</span>
      <div
        className="seg-bar"
        ref={ref}
        role="img"
        aria-label={`${label}: ${visible.map((s) => `${s.name} ${fmtPct(s.value)}`).join(', ')}`}
      >
        {visible.map((s) => {
          const text = fmtPct(s.value, 1)
          const px = total > 0 ? (usable * s.value) / total : 0
          return (
            <div
              key={s.key}
              className="seg"
              style={{ flex: `${s.value} 1 0`, background: `var(--series-${s.slot})`, color: `var(--series-${s.slot}-ink)` }}
              {...tip(s.tip)}
            >
              {px >= labelWidth(text) ? text : null}
            </div>
          )
        })}
      </div>
    </div>
  )
}

/* ───────────── 목표 대비 미터 목록: 행마다 현재 막대 + 목표 눈금 ───────────── */

export interface MeterRow {
  key: string
  name: string
  href?: string
  sub?: string
  value: number
  target?: number | null
  max?: number | null
  status?: Status
  figures: ReactNode
  tip: ReactNode
}

export function MeterLegend({ showMax }: { showMax: boolean }) {
  return (
    <ul className="legend">
      <li>
        <span className="swatch" style={{ background: 'var(--series-1)' }} />
        현재 비중
      </li>
      <li>
        <span className="tick-key" />
        목표
      </li>
      {showMax && (
        <li>
          <span className="tick-key max" />
          점검 상한
        </li>
      )}
    </ul>
  )
}

export function TargetMeterList({ rows, axisLabel }: { rows: MeterRow[]; axisLabel: string }) {
  const tip = useTip()
  const peak = Math.max(0, ...rows.flatMap((r) => [r.value, r.target ?? 0, r.max ?? 0]))
  const { max, step } = niceMax(peak)
  const ticks: number[] = []
  for (let t = 0; t <= max + 1e-9; t += step) ticks.push(t)
  const pos = (v: number) => `${(Math.min(v, max) / max) * 100}%`

  return (
    <div className="meter-list">
      {rows.map((r) => (
        <div className="meter-row" key={r.key} {...tip(r.tip)} tabIndex={r.href ? -1 : 0} aria-label={`${r.name} ${fmtPct(r.value)}`}>
          <div className="meter-name">
            {r.href ? <a className="text-link" href={r.href}>{r.name}</a> : <span>{r.name}</span>}
            {r.sub && <small>{r.sub}</small>}
          </div>
          <div className="meter-track">
            {ticks.map((t) => (
              <span key={t} className="gridline" style={{ left: pos(t) }} />
            ))}
            {r.value > 0 && <span className="meter-bar" style={{ width: pos(r.value) }} />}
            {r.target != null && <span className="meter-tick" style={{ left: pos(r.target) }} />}
            {r.max != null && <span className="meter-tick max" style={{ left: pos(r.max) }} />}
          </div>
          <div className="meter-figures">{r.figures}</div>
          <div className="meter-status">{r.status && <StatusBadge status={r.status} />}</div>
        </div>
      ))}
      <div className="meter-row axis" aria-hidden="true">
        <div className="meter-name">
          <small>{axisLabel}</small>
        </div>
        <div className="meter-track axis">
          {ticks.map((t) => (
            <span key={t} className="axis-tick" style={{ left: pos(t) }}>
              {t}%
            </span>
          ))}
        </div>
        <div />
        <div />
      </div>
    </div>
  )
}

/* ───────────── 순위 막대: 단일 계열, 값은 막대 끝에 ───────────── */

export interface RankedRow {
  key: string
  name: string
  sub?: string
  value: number
  label: string
  tip: ReactNode
}

const LABEL_ROOM = 64 // 막대 끝 값 라벨 자리(px)

export function RankedBars({ rows, threshold }: { rows: RankedRow[]; threshold?: { value: number; label: string } }) {
  const tip = useTip()
  const peak = Math.max(0, ...rows.map((r) => r.value), threshold?.value ?? 0)
  const { max } = niceMax(peak)
  const at = (v: number) => `calc((100% - ${LABEL_ROOM}px) * ${Math.min(v, max) / max})`
  return (
    <div className="ranked">
      {rows.map((r) => (
        <div className="ranked-row" key={r.key} {...tip(r.tip)} aria-label={`${r.name} ${r.label}`}>
          <div className="ranked-name">
            <span>{r.name}</span>
            {r.sub && <small>{r.sub}</small>}
          </div>
          <div className="ranked-track">
            {threshold && <span className="threshold" style={{ left: at(threshold.value) }} />}
            {r.value > 0 && <span className="ranked-bar" style={{ width: at(r.value) }} />}
            <span className="ranked-value" style={{ left: `calc(${at(r.value)} + 6px)` }}>
              {r.label}
            </span>
          </div>
        </div>
      ))}
      {threshold && (
        <div className="ranked-row threshold-note" aria-hidden="true">
          <div />
          <div className="ranked-track">
            <span className="threshold-label" style={{ left: at(threshold.value) }}>
              {threshold.label}
            </span>
          </div>
        </div>
      )}
    </div>
  )
}
