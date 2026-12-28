import { useState, type ReactNode } from 'react'
import type { PortfolioView, SectorChange, StockView, Summary } from '../api'
import { fmtKrw, fmtKrwSigned, fmtNum, fmtPct, fmtPp, fmtSectorAllocations } from '../format'
import { MeterLegend, RankedBars, SegmentLegend, SegmentedBar, TargetMeterList, type MeterRow } from './Charts'
import { LevelBadge, StatusBadge } from './StatusBadge'
import { TipRows } from './Tooltip'
import { WatchStockDialog } from './WatchStockDialog'

export function Card({ title, sub, actions, children, className }: { title: string; sub?: ReactNode; actions?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={`card ${className ?? ''}`}>
      <header className="card-head">
        <div>
          <h2>{title}</h2>
          {sub && <p className="card-sub">{sub}</p>}
        </div>
        {actions && <div className="card-actions">{actions}</div>}
      </header>
      {children}
    </section>
  )
}

function ViewToggle({ table, onChange }: { table: boolean; onChange: (table: boolean) => void }) {
  return (
    <div className="toggle" role="group" aria-label="보기 방식">
      <button type="button" aria-pressed={!table} onClick={() => onChange(false)}>
        차트
      </button>
      <button type="button" aria-pressed={table} onClick={() => onChange(true)}>
        표
      </button>
    </div>
  )
}

/* ───────────── KPI ───────────── */

export function KpiRow({ s }: { s: Summary }) {
  const equity = s.assetClasses.find((a) => a.code === 'equity')
  const top = s.topHoldings[0]
  const critical = s.alerts.filter((a) => a.level === 'CRITICAL').length
  const warning = s.alerts.filter((a) => a.level === 'WARNING').length
  return (
    <div className="kpi-row">
      <div className="kpi hero">
        <span className="kpi-label">전체 평가액</span>
        <span className="hero-value">{fmtKrw(s.totalValue)}</span>
        <span className="kpi-note">
          보유 {fmtNum(s.stockCount - s.unheldStockCount)}종목 · 잔고 {fmtNum(s.holdingCount)}건
          {s.unheldStockCount > 0 ? ` · 관심 ${fmtNum(s.unheldStockCount)}종목` : ''}
        </span>
      </div>
      {equity && (
        <div className="kpi">
          <span className="kpi-label">주식 위험자산 비중</span>
          <span className="kpi-value">{fmtPct(equity.currentWeight)}</span>
          <span className="kpi-note">
            목표 {fmtPct(equity.targetWeight, 0)} · {fmtPp(equity.diffPp)} <StatusBadge status={equity.status} />
          </span>
        </div>
      )}
      {top && (
        <div className="kpi">
          <span className="kpi-label">최대 단일 종목</span>
          <span className="kpi-value">{fmtPct(top.weight)}</span>
          <span className="kpi-note">
            {top.name} · 한도 {fmtPct(s.settings.singleHoldingMaxWeight, 0)}
            {top.weight > s.settings.singleHoldingMaxWeight && <StatusBadge status="OVER_MAX" />}
          </span>
        </div>
      )}
      <div className="kpi">
        <span className="kpi-label">점검 필요</span>
        <span className="kpi-value">{critical + warning}건</span>
        <span className="kpi-note">
          {critical > 0 && <LevelBadge level="CRITICAL" />} {critical} · {warning > 0 && <LevelBadge level="WARNING" />} {warning}
        </span>
      </div>
    </div>
  )
}

export function ClassificationStatus({ s }: { s: Summary }) {
  if (!s.unclassifiedStockCount) return null
  return (
    <section className="classification-status" aria-label="내 분류 현황">
      {s.sectorCoverage != null && <div className="sector-coverage">
        <span>주식 섹터 분류율 <strong>{fmtPct(s.sectorCoverage)}</strong></span>
        <progress aria-label="주식 섹터 분류율" value={s.sectorCoverage} max={100} />
      </div>}
      <span>미분류 {fmtNum(s.unclassifiedStockCount)}종목 · <strong>{fmtKrw(s.unclassifiedValue)}</strong></span>
      <a className="text-link" href="#settings?tab=allocation&sector=unclassified">내 기준으로 분류하기</a>
    </section>
  )
}

/* ───────────── Level 1: 자산군 ───────────── */

export function AssetClassCard({ s }: { s: Summary }) {
  const slot = (i: number) => (i < 8 ? i + 1 : 8)
  const segments = (pick: 'current' | 'target') =>
    s.assetClasses.map((a, i) => ({
      key: a.code,
      name: a.name,
      slot: slot(i),
      value: pick === 'current' ? a.currentWeight : a.targetWeight,
      tip: (
        <TipRows
          title={a.name}
          rows={[
            { label: '현재 비중', value: fmtPct(a.currentWeight) },
            { label: '현재 금액', value: fmtKrw(a.currentValue) },
            { label: '목표 비중', value: fmtPct(a.targetWeight) },
            { label: '목표 금액', value: fmtKrw(a.targetValue) },
            { label: '목표 대비 차액', value: fmtKrwSigned(a.gapValue) },
          ]}
        />
      ),
    }))
  return (
    <Card
      title="자산군 배분"
      sub={
        <>
          포트폴리오 전체 대비 · 허용 범위 ±{s.settings.rebalanceBandPp}%p
          {Math.abs(s.assetClassTargetSum - 100) > 0.01 && <> · 목표 합계 {fmtPct(s.assetClassTargetSum)}</>}
        </>
      }
    >
      <SegmentLegend items={s.assetClasses.map((a, i) => ({ key: a.code, name: a.name, slot: slot(i) }))} />
      <div className="seg-chart">
        <SegmentedBar label="현재" segments={segments('current')} />
        <SegmentedBar label="목표" segments={segments('target')} />
      </div>
      <div className="table-wrap">
        <table className="data">
          <thead>
            <tr>
              <th>자산군</th>
              <th className="num">현재 금액</th>
              <th className="num">현재</th>
              <th className="num">목표</th>
              <th className="num">차이</th>
              <th className="num">목표까지</th>
              <th>상태</th>
            </tr>
          </thead>
          <tbody>
            {s.assetClasses.map((a, i) => (
              <tr key={a.code}>
                <td>
                  <span className="swatch" style={{ background: `var(--series-${slot(i)})` }} />
                  {a.name}
                </td>
                <td className="num">{fmtKrw(a.currentValue)}</td>
                <td className="num">{fmtPct(a.currentWeight)}</td>
                <td className="num">{fmtPct(a.targetWeight)}</td>
                <td className="num">{fmtPp(a.diffPp)}</td>
                <td className="num">{fmtKrwSigned(a.gapValue)}</td>
                <td>
                  <StatusBadge status={a.status} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="footnote">목표까지 = 목표 금액 − 현재 금액 (+는 부족, −는 초과)</p>
    </Card>
  )
}

/* ───────────── 경고 ───────────── */

export function AlertsCard({ s }: { s: Summary }) {
  return (
    <Card title="점검 알림" sub="전략 규칙 기준 자동 계산">
      {s.alerts.length === 0 ? (
        <p className="empty">모든 비중이 허용 범위 안에 있습니다.</p>
      ) : (
        <ul className="alerts">
          {s.alerts.map((a, i) => (
            <li key={i}>
              <LevelBadge level={a.level} />
              <span>{a.message}</span>
            </li>
          ))}
        </ul>
      )}
    </Card>
  )
}

/* ───────────── Level 2: 섹터 ───────────── */

export function SectorCard({ s, view }: { s: Summary; view: PortfolioView }) {
  const [table, setTable] = useState(false)
  const href = (id: number) => `#sectors?view=${view}&sector=${id}`
  const unclassifiedWeight = s.sectorCoverage == null ? 0 : 100 - s.sectorCoverage
  const rows: MeterRow[] = s.sectors.map((x) => ({
    key: String(x.id),
    name: x.name,
    href: href(x.id),
    sub: x.holdings.length ? x.holdings.join(', ') : '보유 없음',
    value: x.weightInEquity,
    target: x.targetWeight,
    max: x.maxWeight,
    status: x.status,
    figures: (
      <>
        <strong>{fmtPct(x.weightInEquity)}</strong>
        <span className="muted"> / {fmtPct(x.targetWeight, 0)}</span>
        <span className="figure-gap">{fmtKrwSigned(x.gapValue)}</span>
      </>
    ),
    tip: (
      <TipRows
        title={x.name}
        rows={[
          { label: '위험자산 내 현재', value: fmtPct(x.weightInEquity) },
          { label: '목표', value: fmtPct(x.targetWeight) + (x.maxWeight != null ? ` (상한 ${fmtPct(x.maxWeight, 0)})` : '') },
          { label: '현재 금액', value: fmtKrw(x.currentValue) },
          { label: '목표 금액', value: fmtKrw(x.targetValue) },
          { label: '목표까지', value: fmtKrwSigned(x.gapValue) },
          { label: '포트폴리오 전체 대비', value: fmtPct(x.weightInTotal) },
        ]}
      />
    ),
  }))
  if (s.unclassifiedEquityValue > 0) {
    rows.push({
      key: 'unclassified',
      name: '미분류',
      sub: '섹터에 배정되지 않은 평가액',
      value: unclassifiedWeight,
      figures: <strong>{fmtPct(unclassifiedWeight)}</strong>,
      tip: <TipRows title="미분류" rows={[{ label: '금액', value: fmtKrw(s.unclassifiedEquityValue) }]} />,
    })
  }
  return (
    <Card
      title="섹터 배분"
      sub={
        <>
          주식 위험자산 {fmtKrw(s.equityValue)} 내 비중 · 목표 금액 = 포트폴리오 전체 × 위험자산 목표 × 섹터 목표
          {Math.abs(s.sectorTargetSum - 100) > 0.01 && <> · 목표 합계 {fmtPct(s.sectorTargetSum)}</>}
        </>
      }
      actions={<ViewToggle table={table} onChange={setTable} />}
    >
      {table ? (
        <div className="table-wrap">
          <table className="data">
            <thead>
              <tr>
                <th>섹터</th>
                <th className="num">현재 금액</th>
                <th className="num">위험자산 내</th>
                <th className="num">목표</th>
                <th className="num">상한</th>
                <th className="num">포트폴리오 전체</th>
                <th className="num">전체 기준 목표</th>
                <th className="num">목표 금액</th>
                <th className="num">목표까지</th>
                <th>상태</th>
                <th>구성</th>
              </tr>
            </thead>
            <tbody>
              {s.sectors.map((x) => (
                <tr key={x.id}>
                  <td title={x.description}><a className="text-link" href={href(x.id)}>{x.name}</a></td>
                  <td className="num">{fmtKrw(x.currentValue)}</td>
                  <td className="num">{fmtPct(x.weightInEquity)}</td>
                  <td className="num">{fmtPct(x.targetWeight)}</td>
                  <td className="num">{x.maxWeight != null ? fmtPct(x.maxWeight) : '—'}</td>
                  <td className="num">{fmtPct(x.weightInTotal)}</td>
                  <td className="num">{fmtPct(x.targetWeightInTotal)}</td>
                  <td className="num">{fmtKrw(x.targetValue)}</td>
                  <td className="num">{fmtKrwSigned(x.gapValue)}</td>
                  <td>
                    <StatusBadge status={x.status} />
                  </td>
                  <td className="wrap">{x.holdings.join(', ')}</td>
                </tr>
              ))}
              {s.unclassifiedEquityValue > 0 && (
                <tr>
                  <td>미분류</td>
                  <td className="num">{fmtKrw(s.unclassifiedEquityValue)}</td>
                  <td className="num">{fmtPct(unclassifiedWeight)}</td>
                  <td colSpan={8} />
                </tr>
              )}
            </tbody>
          </table>
        </div>
      ) : (
        <>
          <MeterLegend showMax={s.sectors.some((x) => x.maxWeight != null)} />
          <TargetMeterList rows={rows} axisLabel="위험자산 내 비중" />
        </>
      )}
    </Card>
  )
}

/* ───────────── 섹터 그룹 + 소유자 ───────────── */

export function GroupsCard({ s }: { s: Summary }) {
  const rows: MeterRow[] = s.sectorGroups.map((g) => ({
    key: String(g.id),
    name: g.name,
    sub: g.sectors.join(' + '),
    value: g.weightInEquity,
    target: g.targetWeight,
    max: g.maxWeight,
    status: g.status,
    figures: (
      <>
        <strong>{fmtPct(g.weightInEquity)}</strong>
        <span className="muted">
          {g.targetWeight != null && ` / ${fmtPct(g.targetWeight, 0)}`}
          {g.maxWeight != null && ` · 상한 ${fmtPct(g.maxWeight, 0)}`}
        </span>
      </>
    ),
    tip: (
      <TipRows
        title={g.name}
        rows={[
          { label: '위험자산 내 합산', value: fmtPct(g.weightInEquity) },
          { label: '합산 금액', value: fmtKrw(g.currentValue) },
          ...(g.targetWeight != null ? [{ label: '목표', value: fmtPct(g.targetWeight) }] : []),
          ...(g.maxWeight != null ? [{ label: '점검 상한', value: fmtPct(g.maxWeight) }] : []),
        ]}
      />
    ),
  }))
  return (
    <Card title="섹터 그룹 합산 점검" sub="여러 섹터를 묶은 집중위험 점검선">
      {rows.length === 0 ? (
        <p className="empty">섹터 그룹이 없습니다.</p>
      ) : (
        <>
          <MeterLegend showMax={s.sectorGroups.some((g) => g.maxWeight != null)} />
          <TargetMeterList rows={rows} axisLabel="위험자산 내 비중" />
        </>
      )}
      <h3 className="subhead">소유자별</h3>
      <table className="data compact">
        <tbody>
          {s.owners.map((o) => (
            <tr key={o.owner}>
              <td>{o.owner}</td>
              <td className="num">{fmtKrw(o.value)}</td>
              <td className="num">{fmtPct(o.weight)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Card>
  )
}

/* ───────────── 상위 종목 ───────────── */

export function TopHoldingsCard({ s }: { s: Summary }) {
  const limit = s.settings.singleHoldingMaxWeight
  return (
    <Card title="상위 10개 종목" sub="포트폴리오 전체 대비 비중 · 여러 계좌의 같은 종목은 합산">
      <RankedBars
        threshold={{ value: limit, label: `단일 종목 한도 ${fmtPct(limit, 0)}` }}
        rows={s.topHoldings.map((h) => ({
          key: String(h.id),
          name: h.name,
          sub: h.sectorAllocations.length ? fmtSectorAllocations(h.sectorAllocations) : undefined,
          value: h.weight,
          label: fmtPct(h.weight),
          tip: (
            <TipRows
              title={h.name}
              rows={[
                { label: '포트폴리오 전체 대비', value: fmtPct(h.weight) },
                { label: '원화 평가액', value: fmtKrw(h.valueKrw) },
                ...(h.sectorAllocations.length ? [{ label: '섹터 비중', value: fmtSectorAllocations(h.sectorAllocations) }] : []),
                ...(h.holdingIds.length > 1 ? [{ label: '합산', value: `보유 ${h.holdingIds.length}건` }] : []),
              ]}
            />
          ),
        }))}
      />
    </Card>
  )
}

/* ───────────── 보조 노출 ───────────── */

export function ExposuresCard({ s }: { s: Summary }) {
  const [table, setTable] = useState(false)
  const tags = [...s.exposures.map((t) => ({ ...t, kind: '보조 노출' })), ...s.strategyTags.map((t) => ({ ...t, kind: '전략 태그' }))]
  tags.sort((a, b) => b.value - a.value)
  return (
    <Card
      title="보조 노출 · 전략 태그"
      sub="중복 위험 확인용 — 한 종목이 여러 태그에 포함되므로 합계는 100%가 아닙니다"
      actions={<ViewToggle table={table} onChange={setTable} />}
    >
      {tags.length === 0 ? (
        <p className="empty">태그가 없습니다.</p>
      ) : table ? (
        <div className="table-wrap">
          <table className="data">
            <thead>
              <tr>
                <th>태그</th>
                <th>구분</th>
                <th className="num">금액</th>
                <th className="num">포트폴리오 전체 대비</th>
                <th>종목</th>
              </tr>
            </thead>
            <tbody>
              {tags.map((t) => (
                <tr key={t.kind + t.tag}>
                  <td>{t.tag}</td>
                  <td>{t.kind}</td>
                  <td className="num">{fmtKrw(t.value)}</td>
                  <td className="num">{fmtPct(t.weight)}</td>
                  <td className="wrap">{t.holdings.join(', ')}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <RankedBars
          rows={tags.map((t) => ({
            key: t.kind + t.tag,
            name: t.tag,
            sub: `${t.kind === '전략 태그' ? '전략 · ' : ''}${t.holdings.join(', ')}`,
            value: t.weight,
            label: fmtPct(t.weight),
            tip: (
              <TipRows
                title={t.tag}
                rows={[
                  { label: '포트폴리오 전체 대비', value: fmtPct(t.weight) },
                  { label: '금액', value: fmtKrw(t.value) },
                  { label: '종목 수', value: `${t.holdings.length}개` },
                ]}
              />
            ),
          }))}
        />
      )}
    </Card>
  )
}

/* ───────────── 전략 메모 (간단한 markdown) ───────────── */

function inline(text: string): ReactNode[] {
  return text.split(/(\*\*[^*]+\*\*|`[^`]+`)/g).map((part, i) => {
    if (part.startsWith('**') && part.endsWith('**')) return <strong key={i}>{part.slice(2, -2)}</strong>
    if (part.startsWith('`') && part.endsWith('`')) return <code key={i}>{part.slice(1, -1)}</code>
    return part
  })
}

export function Markdown({ source }: { source: string }) {
  const blocks: ReactNode[] = []
  let list: { ordered: boolean; items: string[] } | null = null
  const flush = () => {
    if (!list) return
    const items = list.items.map((it, i) => <li key={i}>{inline(it)}</li>)
    blocks.push(list.ordered ? <ol key={blocks.length}>{items}</ol> : <ul key={blocks.length}>{items}</ul>)
    list = null
  }
  for (const raw of source.split('\n')) {
    const line = raw.trim()
    const bullet = line.match(/^[-*]\s+(.*)$/)
    const numbered = line.match(/^\d+\.\s+(.*)$/)
    if (bullet || numbered) {
      const ordered = Boolean(numbered)
      if (list && list.ordered !== ordered) flush()
      list ??= { ordered, items: [] }
      list.items.push((bullet ?? numbered)![1])
      continue
    }
    flush()
    if (!line) continue
    const heading = line.match(/^(#{1,4})\s+(.*)$/)
    if (heading) blocks.push(<h4 key={blocks.length}>{inline(heading[2])}</h4>)
    else blocks.push(<p key={blocks.length}>{inline(line)}</p>)
  }
  flush()
  return <div className="markdown">{blocks}</div>
}

export function NotesCard({ s }: { s: Summary }) {
  const st = s.settings
  return (
    <Card title="내 투자철학 · 점검 기준" actions={<a className="text-link" href="#settings?tab=philosophy">투자철학 편집</a>}>
      <dl className="rules">
        <div>
          <dt>단일 종목 한도</dt>
          <dd>{fmtPct(st.singleHoldingMaxWeight, 0)}</dd>
        </div>
        <div>
          <dt>종목 목표 초과 시 매수 중단 / 리밸런싱</dt>
          <dd>
            +{st.holdingBuyStopPp}%p / +{st.holdingRebalancePp}%p
          </dd>
        </div>
        <div>
          <dt>자산군·섹터 기본 허용 범위</dt>
          <dd>±{st.rebalanceBandPp}%p</dd>
        </div>
      </dl>
      {st.notes.trim() ? <Markdown source={st.notes} /> : <p className="empty">메모가 없습니다.</p>}
    </Card>
  )
}

/* ───────────── 섹터 변경 이력 ───────────── */

export function SectorChangesCard({ changes }: { changes: SectorChange[] }) {
  return (
    <Card title="섹터 비중 변경 이력">
      {changes.length === 0 ? (
        <p className="empty">변경 이력이 없습니다.</p>
      ) : (
        <div className="table-wrap">
          <table className="data">
            <thead>
              <tr>
                <th>일시(UTC)</th>
                <th>종목</th>
                <th>변경</th>
                <th>사유</th>
              </tr>
            </thead>
            <tbody>
              {changes.map((c) => (
                <tr key={c.id}>
                  <td className="nowrap">{c.changedAt}</td>
                  <td>{c.stockName}</td>
                  <td className="wrap">
                    {fmtSectorAllocations(c.fromSectorAllocations)} → {fmtSectorAllocations(c.toSectorAllocations)}
                  </td>
                  <td className="wrap">{c.reason}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </Card>
  )
}

/* ───────────── 모니터링 · 목표 종목 ───────────── */

export function MonitoredStocksCard({ stocks, view, onSaved }: {
  stocks: StockView[]
  view: PortfolioView
  onSaved: () => Promise<void>
}) {
  const tracked = stocks.filter((st) => !st.held || st.targetWeight != null)
  const unheldCount = tracked.filter((st) => !st.held).length
  const targetCount = tracked.filter((st) => st.targetWeight != null).length

  return (
    <Card
      title="모니터링 · 목표 종목"
      sub={tracked.length > 0 && `미보유 관심 종목 ${unheldCount}개 · 목표 비중 설정 ${targetCount}개 — 목표까지 = 목표 금액 − 현재 평가액 (+는 부족)`}
      actions={<WatchStockDialog view={view} onSaved={onSaved} />}
    >
      {tracked.length === 0 ? <p className="empty">등록된 모니터링 또는 목표 종목이 없습니다.</p> : <div className="table-wrap">
        <table className="data">
          <thead>
            <tr>
              <th>종목</th>
              <th>보유 상태</th>
              <th>분류</th>
              <th className="num">현재 평가액</th>
              <th className="num">현재 비중</th>
              <th className="num">목표 비중</th>
              <th className="num">목표 금액</th>
              <th className="num">목표까지</th>
              <th>상태</th>
            </tr>
          </thead>
          <tbody>
            {tracked.map((st) => (
              <tr key={st.id}>
                <td className="name-cell">
                  <span className="name">{st.name}</span>
                  <small>
                    {st.symbol ?? '티커 없음'} · stock #{st.id}
                  </small>
                  {st.note && (
                    <small className="note" title={st.note}>
                      {st.note}
                    </small>
                  )}
                </td>
                <td className="nowrap">
                  {st.held ? (
                    <span className="chip">보유 {st.holdingCount}건</span>
                  ) : (
                    <span className="chip strategy">미보유 모니터링</span>
                  )}
                </td>
                <td className="sector-allocation-text">
                  {st.assetClassName}
                  {st.assetClass === 'equity' && <div className="muted">{fmtSectorAllocations(st.sectorAllocations)}</div>}
                </td>
                <td className="num">{fmtKrw(st.valueKrw)}</td>
                <td className="num">{fmtPct(st.weight)}</td>
                <td className="num">{st.targetWeight != null ? fmtPct(st.targetWeight) : '—'}</td>
                <td className="num">{st.targetValue != null ? fmtKrw(st.targetValue) : '—'}</td>
                <td className="num strong">{st.gapValue != null ? fmtKrwSigned(st.gapValue) : '—'}</td>
                <td>
                  <StatusBadge status={st.status} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>}
    </Card>
  )
}

export function FxLine({ s }: { s: Summary }) {
  const fx = s.fxRates.filter((f) => f.currency !== 'KRW')
  return (
    <>
      {fx.map((f) => (
        <span key={f.currency}>
          {f.currency}/KRW {fmtNum(f.rate)}
        </span>
      ))}
    </>
  )
}

