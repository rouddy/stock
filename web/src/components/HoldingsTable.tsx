import { useMemo, useState } from 'react'
import type { AccountView, HoldingView } from '../api'
import { fmtKrw, fmtKrwSigned, fmtMoney, fmtNum, fmtPct, fmtPctSigned, fmtPp, fmtSectorAllocations } from '../format'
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
  { key: 'sector', label: '섹터 비중' },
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
  accounts,
  initialAccount = ALL,
}: {
  holdings: HoldingView[]
  total: number
  accounts: AccountView[]
  initialAccount?: string
}) {
  const [assetClass, setAssetClass] = useState(ALL)
  const [sector, setSector] = useState(ALL)
  const [owner, setOwner] = useState(ALL)
  const [account, setAccount] = useState(initialAccount)
  const [query, setQuery] = useState('')
  const [sort, setSort] = useState<{ key: SortKey; desc: boolean }>({ key: 'valueKrw', desc: true })
  const options = useMemo(() => {
    const uniq = (xs: (string | null)[]) => [...new Set(xs.filter((x): x is string => Boolean(x)))].sort()
    return {
      assetClasses: [...new Map(holdings.map((h) => [h.assetClass, h.assetClassName])).entries()],
      sectors: uniq(holdings.flatMap((h) => h.sectorAllocations.map((a) => a.sector))),
      owners: uniq(holdings.map((h) => h.owner)),
      accounts: accounts.map((a) => {
        const label = `${a.company} ${a.accountTypeName} ${a.accountNumber}`
        return [String(a.id), a.portfolioOwner ? `${a.portfolioOwner} · ${label}` : label] as const
      }).sort((a, b) => a[1].localeCompare(b[1], 'ko')),
      hasNoAccount: holdings.some((h) => h.accountId == null),
    }
  }, [accounts, holdings])

  const selectedAccount = account === NO_ACCOUNT || options.accounts.some(([id]) => id === account) ? account : ALL
  const rows = useMemo(() => {
    const q = query.trim().toLowerCase()
    const filtered = holdings.filter(
      (h) =>
        (!assetClass || h.assetClass === assetClass) &&
        (!sector || h.sectorAllocations.some((a) => a.sector === sector)) &&
        (!owner || h.owner === owner) &&
        (!selectedAccount || (selectedAccount === NO_ACCOUNT ? h.accountId == null : String(h.accountId) === selectedAccount)) &&
        (!q || [h.name, h.symbol, h.note, ...h.exposures, ...h.strategyTags].some((t) => t?.toLowerCase().includes(q))),
    )
    const dir = sort.desc ? -1 : 1
    return filtered.sort((a, b) => {
      const va = a[sort.key]
      const vb = b[sort.key]
      if (typeof va === 'number' || typeof vb === 'number') return ((Number(va ?? -Infinity) - Number(vb ?? -Infinity)) || 0) * dir
      return String(va ?? '').localeCompare(String(vb ?? ''), 'ko') * dir
    })
  }, [holdings, assetClass, sector, owner, selectedAccount, query, sort])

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
        <select value={sector} onChange={(e) => setSector(e.target.value)} aria-label="섹터 필터">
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
        {(options.accounts.length > 0 || options.hasNoAccount || selectedAccount === NO_ACCOUNT) && (
          <select value={selectedAccount} onChange={(e) => setAccount(e.target.value)} aria-label="계좌 필터">
            <option value={ALL}>전체 계좌</option>
            {options.accounts.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
            {(options.hasNoAccount || selectedAccount === NO_ACCOUNT) && <option value={NO_ACCOUNT}>계좌 미지정</option>}
          </select>
        )}
        <input type="search" placeholder="종목·티커·태그·메모 검색" value={query} onChange={(e) => setQuery(e.target.value)} aria-label="검색" />
      </div>
      {rows.length === 0 && (
        <p className="empty" role="status">{holdings.length === 0 ? '보유 종목이 없습니다.' : '필터에 맞는 보유 종목이 없습니다.'}</p>
      )}
      {rows.length > 0 && <div className="table-wrap">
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
                    {h.symbol ?? '티커 없음'} · 종목 ID {h.stockId} · 잔고 ID {h.id}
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
                <td className="sector-allocation-text">{h.assetClass === 'equity' ? fmtSectorAllocations(h.sectorAllocations) : '—'}</td>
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
      </div>}
    </Card>
  )
}
