import { useMemo, useRef, useState } from 'react'
import { portfolioFetch, type HoldingView } from '../api'
import { fmtKrw, fmtKrwSigned, fmtMoney, fmtNum, fmtPct, fmtPctSigned, fmtPp } from '../format'
import { Card } from './Cards'

type SortKey =
  | 'name'
  | 'owner'
  | 'account'
  | 'assetClassName'
  | 'sector'
  | 'valueKrw'
  | 'weight'
  | 'weightInEquity'
  | 'costBasis'
  | 'unrealizedGainKrw'
  | 'returnRate'

const COLUMNS: { key: SortKey | null; label: string; num?: boolean }[] = [
  { key: 'name', label: '종목' },
  { key: 'owner', label: '소유자' },
  { key: 'account', label: '계좌' },
  { key: 'assetClassName', label: '자산군' },
  { key: 'sector', label: '주 섹터' },
  { key: null, label: '수량', num: true },
  { key: 'costBasis', label: '매입단가', num: true },
  { key: null, label: '현재가', num: true },
  { key: null, label: '평가액(보유 통화)', num: true },
  { key: 'valueKrw', label: '원화 평가액', num: true },
  { key: 'unrealizedGainKrw', label: '평가손익', num: true },
  { key: 'returnRate', label: '수익률', num: true },
  { key: 'weight', label: '비중', num: true },
  { key: 'weightInEquity', label: '위험자산 내', num: true },
  { key: null, label: '종목 목표', num: true },
  { key: null, label: '태그' },
]

const ALL = ''
const NO_ACCOUNT = 'none'
const TEXT_KEYS: SortKey[] = ['name', 'owner', 'account', 'sector', 'assetClassName']

export function HoldingsTable({
  holdings,
  total,
  onImportSuccess,
}: {
  holdings: HoldingView[]
  total: number
  onImportSuccess?: () => void
}) {
  const [assetClass, setAssetClass] = useState(ALL)
  const [sector, setSector] = useState(ALL)
  const [owner, setOwner] = useState(ALL)
  const [account, setAccount] = useState(ALL)
  const [query, setQuery] = useState('')
  const [sort, setSort] = useState<{ key: SortKey; desc: boolean }>({ key: 'valueKrw', desc: true })
  const [importStatus, setImportStatus] = useState<string | null>(null)
  const [importing, setImporting] = useState(false)
  const [pendingImport, setPendingImport] = useState<{ file: File; currencies: string[] } | null>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)

  const importFile = async (file: File, fxRates?: Record<string, number>) => {
    setImporting(true)
    setImportStatus(null)
    try {
      const formData = new FormData()
      formData.append('file', file)
      if (fxRates) formData.append('fx_rates', JSON.stringify(fxRates))
      const res = await portfolioFetch('/api/import-xlsx', { method: 'POST', body: formData })
      if (res.status === 422 && res.headers.get('Content-Type')?.includes('application/json')) {
        const error = (await res.json()) as { missing_fx_rates: string[]; message: string }
        setPendingImport({ file, currencies: error.missing_fx_rates })
        setImportStatus(error.message)
        return
      }
      if (!res.ok) {
        const text = await res.text()
        throw new Error(text || `서버 오류 (${res.status})`)
      }
      interface ImportAccSummary {
        company: string
        account_number: string
        total: number
        inserted: number
        updated: number
        deleted: number
      }
      const data = (await res.json()) as {
        broker_format: string
        accounts: ImportAccSummary[]
        warnings: string[]
      }
      const accSummaries = data.accounts
        .map(
          (a) =>
            `${a.company} ${a.account_number}: ${a.total}개 종목 (신규 ${a.inserted}, 갱신 ${a.updated}, 삭제 ${a.deleted})`,
        )
        .join(' · ')
      setPendingImport(null)
      setImportStatus(`[${data.broker_format}] 가져오기 완료: ${accSummaries}`)
      onImportSuccess?.()
    } catch (err) {
      setImportStatus(`오류: ${err instanceof Error ? err.message : String(err)}`)
    } finally {
      setImporting(false)
    }
  }

  const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.currentTarget.files?.[0]
    if (!file) return
    e.currentTarget.value = ''
    setPendingImport(null)
    void importFile(file)
  }

  const retryImport = (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault()
    if (!pendingImport || importing) return
    const values = new FormData(e.currentTarget)
    const fxRates = Object.fromEntries(pendingImport.currencies.map((code) => [code, Number(values.get(code))]))
    if (Object.values(fxRates).some((rate) => !Number.isFinite(rate) || rate <= 0)) {
      setImportStatus('오류: 환율은 0보다 커야 합니다.')
      return
    }
    void importFile(pendingImport.file, fxRates)
  }

  const options = useMemo(() => {
    const uniq = (xs: (string | null)[]) => [...new Set(xs.filter((x): x is string => Boolean(x)))].sort()
    return {
      assetClasses: [...new Map(holdings.map((h) => [h.assetClass, h.assetClassName])).entries()],
      sectors: uniq(holdings.map((h) => h.sector)),
      owners: uniq(holdings.map((h) => h.owner)),
      accounts: [...new Map(holdings.filter((h) => h.accountId != null).map((h) => [String(h.accountId), h.account ?? ''] as const))].sort((a, b) =>
        a[1].localeCompare(b[1], 'ko'),
      ),
      hasNoAccount: holdings.some((h) => h.accountId == null),
    }
  }, [holdings])

  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    const filtered = holdings.filter(
      (h) =>
        (!assetClass || h.assetClass === assetClass) &&
        (!sector || h.sector === sector) &&
        (!owner || h.owner === owner) &&
        (!account || (account === NO_ACCOUNT ? h.accountId == null : String(h.accountId) === account)) &&
        (!q || [h.name, h.symbol, h.note, ...h.exposures, ...h.strategyTags].some((t) => t?.toLowerCase().includes(q))),
    )
    const dir = sort.desc ? -1 : 1
    return filtered.sort((a, b) => {
      const va = a[sort.key]
      const vb = b[sort.key]
      if (typeof va === 'number' || typeof vb === 'number') return ((Number(va ?? -Infinity) - Number(vb ?? -Infinity)) || 0) * dir
      return String(va ?? '').localeCompare(String(vb ?? ''), 'ko') * dir
    })
  }, [holdings, assetClass, sector, owner, account, query, sort])

  const filteredTotal = rows.reduce((sum, h) => sum + h.valueKrw, 0)
  const toggleSort = (key: SortKey) =>
    setSort((s) => (s.key === key ? { key, desc: !s.desc } : { key, desc: !TEXT_KEYS.includes(key) }))

  return (
    <Card title="보유 종목" sub="열 제목을 눌러 정렬" className="span-all">
      <div className="filters">
        <select value={assetClass} onChange={(e) => setAssetClass(e.target.value)} aria-label="자산군 필터">
          <option value={ALL}>전체 자산군</option>
          {options.assetClasses.map(([code, name]) => (
            <option key={code} value={code}>
              {name}
            </option>
          ))}
        </select>
        <select value={sector} onChange={(e) => setSector(e.target.value)} aria-label="주 섹터 필터">
          <option value={ALL}>전체 섹터</option>
          {options.sectors.map((x) => (
            <option key={x}>{x}</option>
          ))}
        </select>
        <select value={owner} onChange={(e) => setOwner(e.target.value)} aria-label="소유자 필터">
          <option value={ALL}>전체 소유자</option>
          {options.owners.map((x) => (
            <option key={x}>{x}</option>
          ))}
        </select>
        {options.accounts.length > 0 && (
          <select value={account} onChange={(e) => setAccount(e.target.value)} aria-label="계좌 필터">
            <option value={ALL}>전체 계좌</option>
            {options.accounts.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
            {options.hasNoAccount && <option value={NO_ACCOUNT}>계좌 미지정</option>}
          </select>
        )}
        <input type="search" placeholder="종목·티커·태그·메모 검색" value={query} onChange={(e) => setQuery(e.target.value)} aria-label="검색" />
        {onImportSuccess && <><input ref={fileInputRef} type="file" accept=".xlsx" style={{ display: 'none' }} onChange={handleFileChange} />
        <button type="button" className="button" onClick={() => fileInputRef.current?.click()} disabled={importing}>
          {importing ? '엑셀 가져오는 중…' : '내 계좌 엑셀 가져오기'}
        </button></>}
      </div>
      {importStatus && (
        <div role="status" className={importStatus.startsWith('오류') ? 'error-banner' : 'meta'} style={{ margin: '8px 0', fontSize: '13px' }}>
          {importStatus}
        </div>
      )}
      {onImportSuccess && pendingImport && (
        <form className="filters import-fx-rates" onSubmit={retryImport}>
          {pendingImport.currencies.map((code) => (
            <label key={code}>
              {code} 1단위당 원화 환율
              <input name={code} type="number" step="any" required disabled={importing} />
            </label>
          ))}
          <button className="button" type="submit" disabled={importing}>환율 저장 및 가져오기</button>
          <button className="button" type="button" disabled={importing} onClick={() => {
            setPendingImport(null)
            setImportStatus(null)
          }}>취소</button>
        </form>
      )}
      <div className="table-wrap">
        <table className="data holdings">
          <thead>
            <tr>
              {COLUMNS.map((c) => (
                <th key={c.label} className={c.num ? 'num' : undefined} aria-sort={c.key && sort.key === c.key ? (sort.desc ? 'descending' : 'ascending') : undefined}>
                  {c.key ? (
                    <button type="button" className="sort" onClick={() => toggleSort(c.key!)}>
                      {c.label}
                      {sort.key === c.key && <span aria-hidden="true">{sort.desc ? ' ↓' : ' ↑'}</span>}
                    </button>
                  ) : (
                    c.label
                  )}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((h) => (
              <tr key={h.id}>
                <td className="name-cell">
                  <span className="name">{h.name}</span>
                  <small>
                    {h.symbol ?? '티커 없음'} · id {h.id}
                  </small>
                  {h.note && (
                    <small className="note" title={h.note}>
                      {h.note}
                    </small>
                  )}
                </td>
                <td className="nowrap">{h.owner}</td>
                <td className="nowrap">{h.account ?? '미지정'}</td>
                <td className="nowrap">{h.assetClassName}</td>
                <td className="nowrap">{h.sector ?? (h.assetClass === 'equity' ? '미분류' : '—')}</td>
                <td className="num">{h.quantity != null ? fmtNum(h.quantity) : '—'}</td>
                <td className="num">{h.costBasis != null ? fmtMoney(h.costBasis, h.currency) : '—'}</td>
                <td className="num">{h.price != null ? fmtMoney(h.price, h.currency) : '—'}</td>
                <td className="num">{fmtMoney(h.marketValue, h.currency)}</td>
                <td className="num strong">{fmtKrw(h.valueKrw)}</td>
                <td
                  className="num"
                  style={{
                    color:
                      h.unrealizedGainKrw && h.unrealizedGainKrw > 0
                        ? 'var(--status-good)'
                        : h.unrealizedGainKrw && h.unrealizedGainKrw < 0
                          ? 'var(--status-critical)'
                          : undefined,
                  }}
                >
                  {h.unrealizedGainKrw != null ? fmtKrwSigned(h.unrealizedGainKrw) : '—'}
                </td>
                <td
                  className="num"
                  style={{
                    color:
                      h.returnRate && h.returnRate > 0
                        ? 'var(--status-good)'
                        : h.returnRate && h.returnRate < 0
                          ? 'var(--status-critical)'
                          : undefined,
                  }}
                >
                  {h.returnRate != null ? fmtPctSigned(h.returnRate) : '—'}
                </td>
                <td className="num">{fmtPct(h.weight)}</td>
                <td className="num">{h.weightInEquity != null ? fmtPct(h.weightInEquity) : '—'}</td>
                <td className="num">{h.targetWeight != null ? `${fmtPct(h.targetWeight)} (${fmtPp(h.diffPp ?? 0)})` : '—'}</td>
                <td className="tags">
                  {h.strategyTags.map((t) => (
                    <span key={`s-${t}`} className="chip strategy">
                      {t}
                    </span>
                  ))}
                  {h.exposures.map((t) => (
                    <span key={`e-${t}`} className="chip">
                      {t}
                    </span>
                  ))}
                </td>
              </tr>
            ))}
          </tbody>
          <tfoot>
            <tr>
              <td colSpan={9}>{rows.length}개 종목</td>
              <td className="num strong">{fmtKrw(filteredTotal)}</td>
              <td colSpan={2} />
              <td className="num">{fmtPct(total > 0 ? (filteredTotal / total) * 100 : 0)}</td>
              <td colSpan={3} />
            </tr>
          </tfoot>
        </table>
      </div>
    </Card>
  )
}
