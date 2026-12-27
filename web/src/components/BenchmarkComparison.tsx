import { Activity, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react'
import { Card } from './Cards'
import { EtfComparison } from './EtfComparison'
import { MarketCapComparison } from './MarketCapComparison'
import { type ComparisonProps, useEtfNames } from './SectorComparison'

interface Props extends ComparisonProps {
  symbols: string[]
  valuationDate: string | null
  onSaved: () => Promise<void>
}

const MARKET_CAP = 'market-cap'

export function BenchmarkComparison({ symbols, valuationDate, onSaved, ...props }: Props) {
  const { view, sector, applyContribution } = props
  const names = useEtfNames(view, symbols)
  const tabs = [MARKET_CAP, ...symbols]
  const [selected, setSelected] = useState(MARKET_CAP)
  const active = tabs.includes(selected) ? selected : MARKET_CAP
  const basis = applyContribution ? '섹터 배정액' : '전체 보유액'
  const activeTab = useRef<HTMLButtonElement>(null)
  // 상품명이 로드되거나 선택한 탭이 굵어져도 세로 스크롤을 건드리지 않고 탭 전체를 보여준다.
  useLayoutEffect(() => {
    const tab = activeTab.current
    const list = tab?.parentElement
    if (!tab || !list) return
    const bounds = tab.getBoundingClientRect()
    const frame = list.getBoundingClientRect()
    if (bounds.left < frame.left) list.scrollLeft += Math.floor(bounds.left - frame.left)
    else if (bounds.right > frame.right) list.scrollLeft += Math.ceil(bounds.right - frame.right)
  }, [active, names])
  const settings = <a className="text-link" href={`#settings?tab=allocation&view=${view}&sector=${sector.id}`}>벤치마크 설정</a>
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const last = tabs.length - 1
    const next = event.key === 'ArrowRight' ? (index === last ? 0 : index + 1)
      : event.key === 'ArrowLeft' ? (index === 0 ? last : index - 1)
      : event.key === 'Home' ? 0 : event.key === 'End' ? last : null
    if (next == null) return
    event.preventDefault()
    setSelected(tabs[next])
    document.getElementById(`comparison-tab-${tabs[next]}`)?.focus()
  }

  return <Card className="sector-comparison" title="보유 비중 비교" actions={settings}>
    <div className="tabs" role="tablist" aria-label="보유 비중 비교 기준">
      {tabs.map((tab, i) => <button type="button" key={tab} role="tab" id={`comparison-tab-${tab}`}
        ref={active === tab ? activeTab : null}
        aria-controls={`comparison-panel-${tab}`} aria-selected={active === tab} tabIndex={active === tab ? 0 : -1}
        className={`tab-btn ${active === tab ? 'active' : ''}`} onClick={() => setSelected(tab)}
        onKeyDown={(event) => onKeyDown(event, i)}>
        {names.has(tab) && <span className="etf-tab-name" title={names.get(tab)}>{names.get(tab)}</span>}
        {tab === MARKET_CAP ? '시가총액' : tab}
      </button>)}
    </div>
    {tabs.map((tab) => <div key={tab} role="tabpanel" id={`comparison-panel-${tab}`}
      className={tab === MARKET_CAP ? undefined : 'etf-comparison'}
      aria-labelledby={`comparison-tab-${tab}`} tabIndex={0} hidden={tab !== active}>
      <Activity mode={tab === active ? 'visible' : 'hidden'}>
        <p className="card-sub comparison-basis">{tab === MARKET_CAP
          ? `시총을 확인한 보유 기업의 시가총액과 ${basis}을 각각 100%로 환산합니다.`
          : `ETF 상위 10개 종목과 비교합니다. 보유 비중은 섹터 내 모든 종목의 ${basis}을 기준으로 계산합니다.`}</p>
        {tab === MARKET_CAP
          ? <MarketCapComparison {...props} />
          : <EtfComparison {...props} symbol={tab} valuationDate={valuationDate} onSaved={onSaved} />}
      </Activity>
    </div>)}
  </Card>
}
