import { useState, type PointerEvent } from 'react'
import type { StockView } from '../api'
import { fmtKrw, fmtKrwCompact, fmtWeight } from '../format'
import { Card } from './Cards'

export interface SectorHolding {
  stock: StockView
  valueKrw: number
  weight: number | null
  colorIndex: number
}

function sliceColor(index: number) {
  const color = `var(--series-${index % 8 + 1})`
  return index < 8 ? color : `color-mix(in srgb, ${color} 65%, var(--text-primary))`
}

function Donut({ holdings, total }: { holdings: SectorHolding[]; total: number }) {
  const [preview, setPreview] = useState<number | null>(null)
  const [selected, setSelected] = useState<number | null>(null)
  const active = holdings.find(({ stock }) => stock.id === (preview ?? selected))
  const events = (id: number) => ({
    onPointerEnter: (event: PointerEvent) => {
      if (event.pointerType !== 'touch') setPreview(id)
    },
    onPointerLeave: () => setPreview(null),
    onClick: () => setSelected((current) => current === id ? null : id),
  })

  // 서버의 반올림 전 비중을 원주 100에 그대로 대응시킨다. 작은 조각보다 간격이 커지지 않게 한다.
  const positive = holdings.filter(({ weight }) => weight != null && weight > 0)
  let offset = 0
  return <div className="sector-donut-body">
    <div className="sector-donut-ring" aria-hidden="true">
      <svg viewBox="0 0 200 200" fill="none">
        <g transform="rotate(-90 100 100)">
          {positive.map(({ stock, weight, colorIndex }) => {
            const size = weight ?? 0
            const gap = positive.length === 1 ? 0 : Math.min(0.4, size / 8)
            const start = offset + gap / 2
            offset += size
            return <circle key={stock.id} cx="100" cy="100" r="81" pathLength="100"
              stroke={sliceColor(colorIndex)} strokeWidth={active?.stock.id === stock.id ? 34 : 28}
              strokeDasharray={`${size - gap} 100`} strokeDashoffset={-start}
              opacity={active && active.stock.id !== stock.id ? 0.45 : 1}
              {...events(stock.id)} />
          })}
        </g>
      </svg>
      <div className="sector-donut-center">
        {active ? <>
          <span>{active.stock.name}</span>
          <strong>{active.weight == null ? '—' : fmtWeight(active.weight)}</strong>
          <span>{fmtKrwCompact(active.valueKrw)}</span>
        </> : <>
          <span>보유 종목 {holdings.length}개</span>
          <strong>{fmtKrwCompact(total)}</strong>
        </>}
      </div>
    </div>
    <ul className="sector-donut-legend" aria-label="종목별 섹터 내 비중">
      {holdings.map(({ stock, weight, valueKrw, colorIndex }) => <li key={stock.id}>
        <button type="button" aria-pressed={selected === stock.id}
          className={active?.stock.id === stock.id ? 'active' : undefined}
          title={`${stock.symbol ?? stock.name} · ${fmtKrw(valueKrw)}`}
          onFocus={() => setPreview(stock.id)} onBlur={() => setPreview(null)}
          {...events(stock.id)}>
          <span className="swatch" style={{ background: sliceColor(colorIndex) }} />
          <span>{stock.name}</span>
          <strong className="num">{weight == null ? '—' : fmtWeight(weight)}</strong>
        </button>
      </li>)}
    </ul>
  </div>
}

export function SectorDonut({ holdings, total, applyContribution }: {
  holdings: SectorHolding[]
  total: number
  applyContribution: boolean
}) {
  const empty = holdings.length === 0 ? '보유 종목이 없습니다.'
    : holdings.every(({ weight }) => !weight) ? '평가액이 없어 비중을 계산할 수 없습니다.'
    : holdings.some(({ weight }) => weight != null && weight < 0) ? '음수 비중이 있어 보유 종목 표에서 확인해 주세요.'
    : null
  return <Card className="sector-donut" title="섹터 내 보유 비중"
    sub={`ETF 포함 · ${applyContribution ? '섹터 배정액' : '전체 보유액'} 기준`}>
    {empty ? <p className="empty">{empty}</p> : <Donut holdings={holdings} total={total} />}
  </Card>
}
