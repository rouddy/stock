import { useState, type PointerEvent } from 'react'
import type { SectorView, StockView } from '../api'
import { fmtKrw, fmtKrwCompact, fmtPct, fmtWeight } from '../format'
import { Card } from './Cards'

function StockName({ stock }: { stock: StockView }) {
  return <span className="sector-stock-name">
    <strong>{stock.name}</strong>
    {stock.symbol && <small>{stock.symbol}</small>}
  </span>
}

function sliceColor(index: number) {
  const color = `var(--series-${index % 8 + 1})`
  return index < 8 ? color : `color-mix(in srgb, ${color} 65%, var(--text-primary))`
}

export function SectorHoldings({ sector, stocks, applyContribution }: {
  sector: SectorView
  stocks: Map<number, StockView>
  applyContribution: boolean
}) {
  const [preview, setPreview] = useState<number | null>(null)
  const [selected, setSelected] = useState<number | null>(null)
  const holdings = sector.positions.flatMap((position, colorIndex) => {
    const stock = stocks.get(position.stockId)
    if (!stock) return []
    return [{
      stock,
      weight: applyContribution ? position.weight : position.fullWeight,
      valueKrw: applyContribution ? position.valueKrw : stock.valueKrw,
      colorIndex,
    }]
  })
  if (!applyContribution) holdings.sort((a, b) => (b.weight ?? 0) - (a.weight ?? 0) || a.stock.id - b.stock.id)

  const total = applyContribution ? sector.currentValue : sector.fullHoldings.currentValue
  const active = holdings.find(({ stock }) => stock.id === (preview ?? selected))
  const previewEvents = (id: number) => ({
    onPointerEnter: (event: PointerEvent) => {
      if (event.pointerType !== 'touch') setPreview(id)
    },
    onPointerLeave: () => setPreview(null),
  })
  const select = (id: number) => setSelected((current) => current === id ? null : id)
  const chartMessage = holdings.every(({ weight }) => !weight) ? '평가액이 없어 비중을 계산할 수 없습니다.'
    : holdings.some(({ weight }) => weight != null && weight < 0) ? '음수 비중이 있어 보유 종목 표에서 확인해 주세요.'
    : null

  // 서버의 반올림 전 비중을 원주 100에 그대로 대응시킨다. 작은 조각보다 간격이 커지지 않게 한다.
  const positive = holdings.filter(({ weight }) => weight != null && weight > 0)
  let offset = 0
  return <Card className="sector-holdings" title={`보유 종목 ${holdings.length}개`}
    sub={`ETF 포함 · ${applyContribution ? '섹터 배정액' : '전체 보유액'} 기준`}>
    {holdings.length === 0 ? <p className="empty">보유 종목이 없습니다.</p> : <>
      {chartMessage && <p className="empty">{chartMessage}</p>}
      <div className={chartMessage ? undefined : 'sector-holdings-body'}>
        {!chartMessage && <div className="sector-donut-ring" aria-hidden="true">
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
                  onClick={() => select(stock.id)} {...previewEvents(stock.id)} />
              })}
            </g>
          </svg>
          <div className="sector-donut-center">
            {active ? <>
              <span>{active.stock.name}</span>
              <strong>{active.weight == null ? '—' : fmtWeight(active.weight)}</strong>
              <span>{fmtKrwCompact(active.valueKrw)}</span>
            </> : <>
              <span>합계</span>
              <strong>{fmtKrwCompact(total)}</strong>
            </>}
          </div>
        </div>}
        <div className="table-wrap">
          <table className="data" aria-label="섹터 보유 종목">
            <thead><tr>
              <th scope="col">종목</th>
              {applyContribution && <th scope="col" className="num">기여율</th>}
              <th scope="col" className="num">{applyContribution ? '배정액' : '보유액'}</th>
              <th scope="col" className="num">섹터 내 비중</th>
            </tr></thead>
            <tbody>{holdings.map(({ stock, weight, valueKrw, colorIndex }) => {
              const portion = stock.sectorAllocations.find((a) => a.sector === sector.name)?.weight
              return <tr key={stock.id} className={active?.stock.id === stock.id && !chartMessage ? 'active' : undefined}
                {...(!chartMessage && previewEvents(stock.id))}>
                <td>{chartMessage ? <StockName stock={stock} /> :
                  <button type="button" className="sector-holding-name" aria-pressed={selected === stock.id}
                    onClick={() => select(stock.id)} onFocus={() => setPreview(stock.id)} onBlur={() => setPreview(null)}>
                    <span className="swatch" aria-hidden="true" style={{ background: sliceColor(colorIndex) }} />
                    <StockName stock={stock} />
                  </button>}
                </td>
                {applyContribution && <td className="num">{portion == null ? '—' : fmtPct(portion, portion % 1 ? 2 : 0)}</td>}
                <td className="num">{fmtKrw(valueKrw)}</td>
                <td className="num strong">{weight == null ? '—' : fmtWeight(weight)}</td>
              </tr>
            })}</tbody>
          </table>
        </div>
      </div>
    </>}
  </Card>
}

export function SectorWatchlist({ watched }: { watched: StockView[] }) {
  return <Card className="sector-watchlist" title={`관심종목 ${watched.length}개`} sub="이 섹터에 등록한 미보유 종목입니다.">
    {watched.length === 0 ? <p className="empty">등록한 관심종목이 없습니다.</p> :
      <div className="table-wrap">
        <table className="data">
          <thead><tr><th>종목</th><th className="num">전체 자산 내 목표</th></tr></thead>
          <tbody>{watched.map((stock) => <tr key={stock.id}>
            <td>
              <StockName stock={stock} />
              {stock.note && <small className="sector-note">{stock.note}</small>}
            </td>
            <td className="num">{stock.targetWeight == null ? '—' : fmtPct(stock.targetWeight)}</td>
          </tr>)}</tbody>
        </table>
      </div>}
  </Card>
}
