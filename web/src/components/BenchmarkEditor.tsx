import { useCallback, useState } from 'react'
import { api, type PortfolioView } from '../api'
import { RequestError, useEtfNames, useSectorQuery } from './SectorComparison'

interface Draft {
  key: string
  name: string
  description: string
  benchmarkEtfs: string[]
}

interface Props {
  view: PortfolioView
  rows: Draft[]
  selected: Draft
  saving: boolean
  onSelect: (key: string) => void
  onChange: (symbols: string[]) => void
}

function SearchResults({ view, query, selected, saving, onChange }: Omit<Props, 'rows' | 'onSelect'> & { query: string }) {
  const read = useCallback((signal: AbortSignal) => api.searchEtfs(view, query, signal), [view, query])
  const { result, error, retry } = useSectorQuery(read, undefined, 250)
  if (error) return <RequestError message={error} retry={retry} />
  if (!result) return <p className="card-sub" role="status">상장 ETF 검색 중…</p>

  const { benchmarks, unavailable } = result
  return <>
    {unavailable.length > 0 && <RequestError message={`${unavailable.join(', ')} 상장 목록 일부를 불러오지 못했습니다.`} retry={retry} />}
    <p className="card-sub" role="status">{benchmarks.length === 0
      ? '일치하는 ETF가 없습니다. 다른 종목코드나 상품명으로 검색하세요.'
      : `검색 결과 ${benchmarks.length}개${benchmarks.length === 30 ? ' · 최대 30개까지 표시' : ''}`}</p>
    {benchmarks.length > 0 && <ul className="etf-results" aria-label="상장 ETF 검색 결과">
      {benchmarks.map(({ symbol, name, market, objective }) => {
        const added = selected.benchmarkEtfs.includes(symbol)
        return <li key={symbol}>
          <div>
            <strong>{symbol}</strong> <span className="muted">{market}</span> · {name}
            {objective && <p className="card-sub">{objective}</p>}
          </div>
          <button type="button" className="button sm" disabled={added || saving}
            aria-label={`${symbol} ${added ? '추가됨' : '벤치마크 추가'}`}
            onClick={() => onChange([...selected.benchmarkEtfs, symbol])}>
            {added ? '추가됨' : '+ 추가'}
          </button>
        </li>
      })}
    </ul>}
  </>
}

export function BenchmarkEditor({ view, rows, selected, saving, onSelect, onChange }: Props) {
  const [query, setQuery] = useState('')
  const symbols = selected.benchmarkEtfs
  const names = useEtfNames(view, symbols)
  return <section className="benchmark-editor" aria-labelledby="benchmark-heading">
    <h3 id="benchmark-heading">섹터 벤치마크 ETF</h3>
    <p className="card-sub">국내·미국 상장 ETF를 검색해 추가하세요. 섹터를 저장하면 추가한 순서대로 상세 화면에 비교 탭이 생깁니다.</p>
    <div className="benchmark-fields">
      <label>비교할 섹터
        <select className="cell-select" value={selected.key} onChange={(e) => onSelect(e.target.value)} disabled={saving}>
          {rows.map((r, i) => <option value={r.key} key={r.key}>{r.name.trim() || `새 섹터 ${i + 1}`}</option>)}
        </select>
      </label>
      <label>상장 ETF 검색
        <input type="search" className="cell-input" value={query} maxLength={100} autoComplete="off"
          onChange={(e) => setQuery(e.target.value)} placeholder="종목코드 또는 상품명 (예: SOXX, 반도체)" />
      </label>
    </div>
    {selected.description && <p className="card-sub">{selected.description}</p>}
    <div className="benchmark-selection" aria-live="polite">
      {symbols.length === 0 ? <span className="muted">등록한 ETF가 없습니다.</span> : symbols.map((symbol) =>
        <span className="benchmark-chip" key={symbol}>
          <button type="button" aria-label={`${symbol} 상품 검색`} onClick={() => setQuery(symbol)}>
            {names.has(symbol) && `${names.get(symbol)} · `}{symbol}
          </button>
          <button type="button" disabled={saving} aria-label={`${symbol} 벤치마크 제거`}
            onClick={() => onChange(symbols.filter((item) => item !== symbol))}>×</button>
        </span>)}
    </div>
    {query.trim() && <SearchResults view={view} query={query.trim()} selected={selected} saving={saving} onChange={onChange} />}
  </section>
}
