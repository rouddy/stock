import { useEffect, useState } from 'react'
import { api, type StrategyTemplate, type TemplateOptions } from '../api'
import { fmtDateTimeKst, fmtNum, fmtSectorAllocations } from '../format'
import { Card, Markdown } from './Cards'

const defaults = { include_notes: false, include_stocks: false }

function label(item: StrategyTemplate) {
  return item.author || '예시 자산배분 전략'
}

function sharedAt(item: StrategyTemplate) {
  return item.shared_at && fmtDateTimeKst(item.shared_at.replace(' ', 'T') + 'Z')
}

function Preview({ item }: { item: StrategyTemplate }) {
  const { settings, asset_classes, sectors, sector_groups, stocks } = item.strategy
  return <details className="template-preview">
    <summary>자산군 {asset_classes.length}개 · 섹터 {sectors.length}개 · 그룹 {sector_groups.length}개</summary>
    <dl>
      {asset_classes.map(a => <div key={a.code}><dt>{a.name}</dt><dd>{fmtNum(a.target_weight, 4)}%</dd></div>)}
    </dl>
    {sectors.length > 0 && <dl>
      {sectors.map(s => <div key={s.name}><dt>{s.name}
        {s.description && <small>{s.description}</small>}
        {s.benchmark_etfs?.length ? <small>{s.benchmark_etfs.join(' · ')}</small> : null}
      </dt><dd>{fmtNum(s.target_weight, 4)}%</dd></div>)}
    </dl>}
    {sector_groups.length > 0 && <p>점검 그룹 · {sector_groups.map(g => g.name).join(', ')}</p>}
    {item.author && <p>단일 종목 한도 {settings.single_holding_max_weight}% · 기본 허용 범위 {settings.rebalance_band_pp}%p ·
      매수 중단 검토 +{settings.holding_buy_stop_pp}%p · 리밸런싱 검토 +{settings.holding_rebalance_pp}%p</p>}
    {stocks.length > 0 && <dl>
      {stocks.map(s => <div key={s.symbol || s.name}><dt>{s.name}<small>{fmtSectorAllocations(s.sector_allocations)}</small></dt>
        <dd>{s.target_weight == null ? '목표 없음' : fmtNum(s.target_weight, 4) + '%'}</dd></div>)}
    </dl>}
    {settings.notes && <Markdown source={settings.notes} />}
  </details>
}

function Options({ notes, stocks, value, change }: {
  notes?: string
  stocks?: string
  value: TemplateOptions
  change: (value: TemplateOptions) => void
}) {
  return <>
    {notes && <label><input type="checkbox" checked={value.include_notes}
      onChange={event => change({ ...value, include_notes: event.target.checked })} />{notes}</label>}
    {stocks && <label><input type="checkbox" checked={value.include_stocks}
      onChange={event => change({ ...value, include_stocks: event.target.checked })} />{stocks}</label>}
  </>
}

export function StrategyTemplates({ hasFamily, hasNotes, dirty, onCopied }: {
  hasFamily: boolean
  hasNotes: boolean
  dirty: boolean
  onCopied: () => Promise<void>
}) {
  const [templates, setTemplates] = useState<StrategyTemplate[]>([])
  const [revision, setRevision] = useState('')
  const [share, setShare] = useState(defaults)
  const [copy, setCopy] = useState(defaults)
  const [busy, setBusy] = useState(true)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [warnings, setWarnings] = useState<string[]>([])
  const mine = templates.find(item => item.mine)
  const choices = templates.filter(item => !item.mine)
  const selected = choices.find(item => item.revision === revision)

  useEffect(() => {
    let cancelled = false
    void api.strategyTemplates().then(items => {
      if (!cancelled) setTemplates(items)
    }).catch(e => {
      if (!cancelled) setError(e instanceof Error ? e.message : String(e))
    }).finally(() => {
      if (!cancelled) setBusy(false)
    })
    return () => { cancelled = true }
  }, [])

  async function run(action: 'share' | 'unshare' | 'copy' | 'refresh') {
    if (busy) return
    if (action === 'share' && !window.confirm('저장된 전략을 현재 가족과 이후에 합류하는 가족에게 공유할까요? 새로 공유할 때만 내용이 바뀝니다.')) return
    if (action === 'unshare' && !window.confirm('공유를 중단할까요? 가족이 이미 복사한 전략은 유지됩니다.')) return
    if (action === 'copy' && (!selected || !window.confirm('선택한 전략을 내 계정에 복사할까요? 같은 자산군 코드와 섹터·그룹 이름의 설정은 갱신됩니다.'))) return
    setBusy(true)
    setNotice('')
    setWarnings([])
    setError('')
    try {
      if (action === 'copy' && selected) {
        const result = await api.copyStrategy(selected.revision, copy)
        await onCopied()
        setNotice('내 전략에 복사했습니다.' +
          (copy.include_stocks ? ` 종목 분류 ${result.stocks_copied}개 적용 · 현재 미보유 ${result.stocks_skipped}개 제외` : ''))
        setWarnings(result.warnings)
        setCopy(defaults)
      } else {
        if (action === 'share') {
          await api.shareStrategy({ ...share, include_notes: hasNotes && share.include_notes })
          setNotice('저장된 전략을 가족에게 공유했습니다.')
          setShare(defaults)
        }
        if (action === 'unshare') {
          await api.unshareStrategy()
          setNotice('전략 공유를 중단했습니다.')
        }
        setTemplates(await api.strategyTemplates())
        setRevision('')
        setCopy(defaults)
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setBusy(false)
    }
  }

  return <Card title="전략 가져오기와 공유" className="templates"
    sub="복사한 전략은 내 계정에서 따로 관리합니다. 원본을 수정해도 복사본은 바뀌지 않습니다."
    actions={<button className="button sm" disabled={busy} onClick={() => void run('refresh')}>목록 갱신</button>}>
    {dirty && <p role="status" className="settings-scope">자산배분과 투자철학 변경을 저장하거나 되돌리면 공유·복사할 수 있습니다.</p>}
    <div className={hasFamily ? 'grid two' : ''}>
      <div className="template-section">
        <h3>내 전략으로 복사</h3>
        <p className="card-sub">{choices.length > 1 ? '가족이 공유한 전략이나 예시를 선택해 적용할 항목을 확인하세요.' : '예시에서 시작하거나 위에서 내 투자 원칙을 직접 작성하세요.'}</p>
        <select aria-label="가져올 전략" disabled={busy} value={selected?.revision ?? ''}
          onChange={event => { setRevision(event.target.value); setCopy(defaults); setNotice(''); setWarnings([]) }}>
          <option value="">가져올 전략 선택</option>
          {choices.map(item => <option key={item.revision} value={item.revision}>{label(item)}</option>)}
        </select>
        {selected && <>
          {selected.shared_at && <p className="card-sub">공유 시점 · {sharedAt(selected)}</p>}
          <Preview key={selected.revision} item={selected} />
          <p className="card-sub">자산군 코드와 섹터·그룹 이름이 같으면 설정을 갱신하고 나머지는 유지합니다.
            {selected.author && ' 점검 한도도 함께 적용합니다.'} 계좌와 잔고는 바뀌지 않습니다.</p>
          <Options value={copy} change={setCopy}
            notes={selected.strategy.settings.notes && '내 투자 원칙과 개정일 덮어쓰기'}
            stocks={selected.strategy.stocks.length ? '현재 가족 보유 종목의 분류·목표 덮어쓰기' : undefined} />
          <button className="button" disabled={dirty || busy} onClick={() => void run('copy')}>내 전략으로 복사</button>
        </>}
      </div>
      {hasFamily && <div className="template-section">
        <h3>가족에게 공유</h3>
        {mine && <>
          <p className="card-sub">공유 중 · {sharedAt(mine)}</p>
          <p className="card-sub">{mine.strategy.settings.notes ? '투자 원칙 포함' : '투자 원칙 제외'} · 종목 분류 {mine.strategy.stocks.length}개</p>
          <Preview item={mine} />
        </>}
        <p className="card-sub">저장한 자산군과 섹터·그룹의 설명, 목표, 비교 ETF, 점검 한도를 공유합니다. 계좌와 잔고, 관심 종목, 종목 메모는 포함하지 않습니다.</p>
        <Options value={share} change={setShare} notes={hasNotes ? '투자 원칙과 개정일 포함' : undefined}
          stocks="가족 보유 종목의 내 분류·목표 포함" />
        <div className="family-actions">
          <button className="button" disabled={dirty || busy} onClick={() => void run('share')}>{mine ? '새 버전 공유' : '내 전략 공유'}</button>
          {mine && <button className="button danger" disabled={busy} onClick={() => void run('unshare')}>공유 중단</button>}
        </div>
      </div>}
    </div>
    {notice && <p role="status">{notice}</p>}
    {warnings.length > 0 && <ul className="settings-scope">{warnings.map((w, i) => <li key={i}>{w}</li>)}</ul>}
    {error && <p role="alert" className="error-banner">{error}</p>}
  </Card>
}
