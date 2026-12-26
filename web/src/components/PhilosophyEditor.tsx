import { useEffect, useState, type FormEvent } from 'react'
import { api, type Settings, type StrategySettingsPatch } from '../api'
import { Card, Markdown } from './Cards'

const template = ['투자 목적', '투자 원칙', '매수·매도 판단 기준', '리밸런싱 원칙']
  .map(title => `## ${title}\n- `).join('\n\n')

const rules = [
  ['single_holding_max_weight', '단일 종목 한도', '%'],
  ['rebalance_band_pp', '자산군·섹터 허용 범위', '%p'],
  ['holding_buy_stop_pp', '목표 초과 시 매수 중단 검토', '%p'],
  ['holding_rebalance_pp', '목표 초과 시 리밸런싱 검토', '%p'],
] as const

function fields(s: Settings) {
  return {
    notes: s.notes,
    strategy_revised_at: s.strategyRevisedAt ?? '',
    single_holding_max_weight: String(s.singleHoldingMaxWeight),
    rebalance_band_pp: String(s.rebalanceBandPp),
    holding_buy_stop_pp: String(s.holdingBuyStopPp),
    holding_rebalance_pp: String(s.holdingRebalancePp),
  }
}

type Draft = ReturnType<typeof fields>

export function PhilosophyEditor({ settings, onSaved, onDirtyChange }: {
  settings: Settings
  onSaved: () => Promise<void>
  onDirtyChange: (dirty: boolean) => void
}) {
  const [edits, setEdits] = useState<Partial<Draft>>({})
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const saved = fields(settings)
  const draft = { ...saved, ...edits }
  const dirty = (Object.keys(draft) as (keyof Draft)[]).some(key => draft[key] !== saved[key])

  useEffect(() => { onDirtyChange(dirty) }, [dirty, onDirtyChange])

  function change(key: keyof Draft, value: string) {
    setEdits(prev => ({ ...prev, [key]: value }))
    setError('')
    setNotice('')
  }

  async function save(event: FormEvent) {
    event.preventDefault()
    if (!dirty || saving) return
    const patch: StrategySettingsPatch = {}
    if (draft.notes !== saved.notes) patch.notes = draft.notes
    if (draft.strategy_revised_at !== saved.strategy_revised_at) patch.strategy_revised_at = draft.strategy_revised_at || null
    for (const [key] of rules) {
      if (draft[key] !== saved[key]) patch[key] = Number(draft[key])
    }
    setSaving(true)
    setError('')
    try {
      await api.saveStrategySettings(patch)
      await onSaved()
      setEdits({})
      setNotice('내 투자철학과 점검 기준을 저장했습니다.')
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  return (
    <form className="philosophy-editor" onSubmit={e => void save(e)}>
      <Card title="내 투자철학" sub="개인과 가족 전체를 같은 기준으로 점검합니다. 다른 구성원의 전략에는 영향을 주지 않습니다."
        actions={!draft.notes.trim() && <button className="button sm" disabled={saving} type="button"
          onClick={() => change('notes', template)}>작성 틀 넣기</button>}>
        <fieldset disabled={saving}>
          <div className="grid two">
            <label>투자 원칙
              <textarea aria-label="투자 원칙" value={draft.notes} onChange={e => change('notes', e.target.value)}
                placeholder="투자 목적과 종목 선정 기준, 비중을 조정할 시점을 기록해 보세요." rows={12} />
            </label>
            <section className="notes-preview" aria-label="투자 원칙 미리보기">
              <strong>미리보기</strong>
              {draft.notes.trim() ? <Markdown source={draft.notes} /> : (
                <p className="card-sub"># 제목, - 목록, **강조** 등 Markdown 형식을 사용할 수 있습니다.</p>
              )}
            </section>
          </div>
          <div className="integration-fields">
            <label>전략 개정일
              <input type="date" value={draft.strategy_revised_at} onChange={e => change('strategy_revised_at', e.target.value)} />
            </label>
            {rules.map(([key, label, unit]) => (
              <label key={key}>{label} ({unit})
                <input type="number" required min={0} max={100} step="any" value={draft[key]}
                  onChange={e => change(key, e.target.value)} />
              </label>
            ))}
          </div>
        </fieldset>
        {error && <p role="alert" className="error-banner">{error}</p>}
        <div className="save-bar">
          <span role="status" className="save-bar-info">{notice || '저장한 원칙은 대시보드와 MCP에 반영됩니다.'}</span>
          <div className="save-bar-actions">
            <button className="button" type="button" disabled={saving || !dirty}
              onClick={() => { setEdits({}); setError(''); setNotice('') }}>되돌리기</button>
            <button className="button primary" type="submit" disabled={saving || !dirty}>
              {saving ? '저장 중…' : '투자철학 저장'}
            </button>
          </div>
        </div>
      </Card>
    </form>
  )
}
