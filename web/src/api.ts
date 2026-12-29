// Rocket 서버 GraphQL API(/api/graphql) 및 REST API(/api/*) 클라이언트.
// 타입은 서버 스키마(server/src/summary.rs, model.rs의 SimpleObject)와 일치해야 한다.
// 스키마는 /api/graphiql 에서 확인할 수 있다.

export type Status = 'OK' | 'OVER' | 'UNDER' | 'OVER_MAX'
export type AlertLevel = 'CRITICAL' | 'WARNING' | 'INFO'
export type AlertScope = 'ASSET_CLASS' | 'SECTOR' | 'SECTOR_GROUP' | 'HOLDING' | 'CONFIG'
export type AccountType = 'GENERAL' | 'ISA' | 'PENSION_SAVINGS' | 'CMA' | 'GOLD'

export interface Settings {
  title: string
  baseCurrency: string
  valuationDate: string | null
  strategyRevisedAt: string | null
  singleHoldingMaxWeight: number
  holdingBuyStopPp: number
  holdingRebalancePp: number
  rebalanceBandPp: number
  notes: string
  updatedAt: string
}

export interface FxRate {
  currency: string
  rate: number
  updatedAt: string
}

export interface AssetClassView {
  code: string
  name: string
  currentValue: number
  currentWeight: number
  targetWeight: number
  targetValue: number
  gapValue: number
  diffPp: number
  tolerancePp: number
  status: Status
}

interface SectorValuation {
  currentValue: number
  weightInEquity: number
  weightInTotal: number
  diffPp: number
  status: Status
}

export interface SectorView extends SectorValuation {
  id: number
  name: string
  description: string
  fullHoldings: SectorValuation
  targetWeight: number
  targetWeightInTotal: number
  targetValue: number
  gapValue: number
  maxWeight: number | null
  tolerancePp: number
  holdings: string[]
  positions: { stockId: number; valueKrw: number; weight: number | null; fullWeight: number | null }[]
}

export interface EtfSearch {
  benchmarks: { symbol: string; name: string; market: string; objective: string | null }[]
  unavailable: string[]
}

export interface HoldingBreakdown {
  fullValueKrw: number
  allocatedValueKrw: number
  allocationPct: number | null
  fullWeight: number | null
}

export interface SectorEtf {
  symbol: string
  name: string
  source: string
  sourceUrl: string
  asOf: string | null
  rows: {
    name: string
    symbol: string | null
    etfWeight: number
    holding: HoldingBreakdown | null
    currentSectorWeight: number | null
    currentDiffPp: number | null
    fullDiffPp: number | null
    matchStatus: 'matched' | 'etf_only' | 'unresolved'
    held: boolean | null
    trackedStockId: number | null
    providerName: string | null
    unresolvedIds: number[]
  }[]
}

export interface SectorMarketCaps {
  coverage: number
  fullCoverage: number
  incomplete: boolean
  rows: {
    stockIds: number[]
    marketCapKrw: number
    asOf: string
    marketCapWeight: number
    holding: HoldingBreakdown
    holdingWeight: number
    diffPp: number
    multiple: number
    fullDiffPp: number
    fullMultiple: number
  }[]
}

export interface SectorGroupView {
  id: number
  name: string
  description: string
  sectors: string[]
  currentValue: number
  weightInEquity: number
  targetWeight: number | null
  maxWeight: number | null
  status: Status
}

export interface AccountView {
  portfolioOwner: string | null
  id: number
  company: string
  accountNumber: string
  accountType: AccountType
  accountTypeName: string
  updatedAt: string
  lastSyncedAt: string | null
  holdingCount: number
  value: number
  weight: number
}

export interface OwnerView {
  owner: string
  value: number
  weight: number
}

export interface TagView {
  tag: string
  value: number
  weight: number
  holdings: string[]
}

export interface Alert {
  level: AlertLevel
  scope: AlertScope
  subject: string
  message: string
}

export interface SectorAllocation {
  sector: string
  weight: number
}

export interface TopHolding {
  id: number
  holdingIds: number[]
  name: string
  sectorAllocations: SectorAllocation[]
  valueKrw: number
  weight: number
}

export interface Summary {
  settings: Settings
  fxRates: FxRate[]
  totalValue: number
  equityValue: number
  holdingCount: number
  stockCount: number
  unheldStockCount: number
  assetClasses: AssetClassView[]
  assetClassTargetSum: number
  sectors: SectorView[]
  sectorTargetSum: number
  unclassifiedEquityValue: number
  sectorCoverage: number | null
  unclassifiedValue: number
  unclassifiedStockCount: number
  sectorGroups: SectorGroupView[]
  owners: OwnerView[]
  accounts: AccountView[]
  unassignedAccountValue: number
  exposures: TagView[]
  strategyTags: TagView[]
  topHoldings: TopHolding[]
  alerts: Alert[]
}

export interface StockView {
  id: number
  name: string
  symbol: string | null
  assetClass: string
  assetClassName: string
  sectorAllocations: SectorAllocation[]
  held: boolean
  holdingCount: number
  holdingIds: number[]
  accounts: string[]
  valueKrw: number
  weight: number
  weightInEquity: number | null
  targetWeight: number | null
  targetValue: number | null
  gapValue: number | null
  diffPp: number | null
  status: Status
  exposures: string[]
  strategyTags: string[]
  note: string | null
  updatedAt: string
}

export interface StockSearchResult {
  name: string
  symbol: string
  code: string
  market: string
  registered: boolean
  unresolved_ids: number[]
}

export interface HoldingView {
  id: number
  stockId: number
  name: string
  symbol: string | null
  owner: string
  accountId: number | null
  account: string | null
  accountType: AccountType | null
  assetClass: string
  assetClassName: string
  sector: string | null
  sectorAllocations: SectorAllocation[]
  currency: string
  quantity: number | null
  price: number | null
  marketValue: number
  fxRate: number
  valueKrw: number
  weight: number
  weightInEquity: number | null
  targetWeight: number | null
  diffPp: number | null
  exposures: string[]
  strategyTags: string[]
  note: string | null
  costBasis: number | null
  purchaseAmount: number | null
  unrealizedGain: number | null
  unrealizedGainKrw: number | null
  returnRate: number | null
  updatedAt: string
}

export interface SectorChange {
  id: number
  stockId: number
  stockName: string
  fromSectorAllocations: SectorAllocation[]
  toSectorAllocations: SectorAllocation[]
  reason: string
  changedAt: string
}

export interface AssetClassConfig {
  code: string
  name: string
  targetWeight: number
  tolerancePp: number | null
  sortOrder: number
}

export interface SectorConfig {
  id: number
  name: string
  description: string
  benchmarkEtfs: string[]
  targetWeight: number
  maxWeight: number | null
  tolerancePp: number | null
  sortOrder: number
}

export interface StrategyConfig {
  assetClasses: AssetClassConfig[]
  sectors: SectorConfig[]
  assetClassTargetSum: number
  sectorTargetSum: number
}

export interface Dashboard {
  summary: Summary
  stocks: StockView[]
  holdings?: HoldingView[]
  sectorChanges: SectorChange[]
  strategy: StrategyConfig
}

const DASHBOARD_QUERY = /* GraphQL */ `
  fragment Tag on TagView {
    tag
    value
    weight
    holdings
  }

  query Dashboard($changeLimit: Int!, $includeHoldings: Boolean!) {
    summary {
      settings {
        title
        baseCurrency
        valuationDate
        strategyRevisedAt
        singleHoldingMaxWeight
        holdingBuyStopPp
        holdingRebalancePp
        rebalanceBandPp
        notes
        updatedAt
      }
      fxRates {
        currency
        rate
        updatedAt
      }
      totalValue
      equityValue
      holdingCount
      stockCount
      unheldStockCount
      assetClasses {
        code
        name
        currentValue
        currentWeight
        targetWeight
        targetValue
        gapValue
        diffPp
        tolerancePp
        status
      }
      assetClassTargetSum
      sectors {
        id
        name
        description
        currentValue
        weightInEquity
        weightInTotal
        targetWeight
        targetWeightInTotal
        targetValue
        gapValue
        diffPp
        maxWeight
        tolerancePp
        status
        holdings
        fullHoldings { currentValue weightInEquity weightInTotal diffPp status }
        positions { stockId valueKrw weight fullWeight }
      }
      sectorTargetSum
      unclassifiedEquityValue
      sectorCoverage
      unclassifiedValue
      unclassifiedStockCount
      sectorGroups {
        id
        name
        description
        sectors
        currentValue
        weightInEquity
        targetWeight
        maxWeight
        status
      }
      owners {
        owner
        value
        weight
      }
      accounts {
        id
        company
        accountNumber
        portfolioOwner
        accountType
        accountTypeName
        updatedAt
        lastSyncedAt
        holdingCount
        value
        weight
      }
      unassignedAccountValue
      exposures {
        ...Tag
      }
      strategyTags {
        ...Tag
      }
      topHoldings {
        id
        holdingIds
        name
        sectorAllocations { sector weight }
        valueKrw
        weight
      }
      alerts {
        level
        scope
        subject
        message
      }
    }
    stocks {
      id
      name
      symbol
      assetClass
      assetClassName
      sectorAllocations { sector weight }
      held
      holdingCount
      holdingIds
      accounts
      valueKrw
      weight
      weightInEquity
      targetWeight
      targetValue
      gapValue
      diffPp
      status
      exposures
      strategyTags
      note
      updatedAt
    }
    holdings @include(if: $includeHoldings) {
      id
      stockId
      name
      symbol
      owner
      accountId
      account
      accountType
      assetClass
      assetClassName
      sector
      sectorAllocations { sector weight }
      currency
      quantity
      price
      marketValue
      fxRate
      valueKrw
      weight
      weightInEquity
      targetWeight
      diffPp
      exposures
      strategyTags
      note
      costBasis
      purchaseAmount
      unrealizedGain
      unrealizedGainKrw
      returnRate
      updatedAt
    }
    sectorChanges(limit: $changeLimit) {
      id
      stockId
      stockName
      fromSectorAllocations { sector weight }
      toSectorAllocations { sector weight }
      reason
      changedAt
    }
    strategy {
      assetClasses {
        code
        name
        targetWeight
        tolerancePp
        sortOrder
      }
      sectors {
        id
        name
        description
        benchmarkEtfs
        targetWeight
        maxWeight
        tolerancePp
        sortOrder
      }
      assetClassTargetSum
      sectorTargetSum
    }
  }
`

interface GraphQLResponse<T> {
  data?: T | null
  errors?: { message: string }[]
}

export type PortfolioView = 'combined' | 'personal'
interface User { id: number; email: string; parent_id: number | null }
export interface FamilySession {
  user: User
  is_system_admin: boolean
  members: User[]
  invitations: { id: number; from: string }[]
  sent_invitations: { id: number; email: string }[]
}
export type Session = FamilySession | { user: null; configured: boolean; login_url: string }

export async function portfolioFetch(url: string, init?: RequestInit) {
  const res = await fetch(url, init)
  if (res.status === 401) window.dispatchEvent(new Event('session-expired'))
  return res
}

async function graphql<T>(view: PortfolioView, query: string, variables?: Record<string, unknown>, signal?: AbortSignal): Promise<T> {
  const res = await portfolioFetch('/api/graphql', {
    method: 'POST',
    signal,
    headers: { 'Content-Type': 'application/json', Accept: 'application/json', 'X-Portfolio-View': view },
    body: JSON.stringify({ query, variables }),
  })
  if (!res.ok) throw new Error(`${res.status} ${res.statusText}`)
  const body = (await res.json()) as GraphQLResponse<T>
  if (body.errors?.length) throw new Error(body.errors.map((e) => e.message).join('; '))
  if (!body.data) throw new Error('빈 응답')
  return body.data
}

export interface StrategySettingsPatch {
  notes?: string
  strategy_revised_at?: string | null
  single_holding_max_weight?: number
  rebalance_band_pp?: number
  holding_buy_stop_pp?: number
  holding_rebalance_pp?: number
}

export interface AssetClassSavePayload {
  code: string
  name: string
  target_weight: number
  tolerance_pp: number | null
  sort_order: number
}

export interface SectorSavePayload {
  id: number | null
  name: string
  description: string
  benchmark_etfs?: string[]
  target_weight: number
  max_weight: number | null
  tolerance_pp: number | null
  sort_order: number
}

export interface StockAllocationPayload {
  id: number
  asset_class: string
  sector_allocations?: SectorAllocation[]
  target_weight?: number | null
  sector_change_reason?: string
}

export interface StockUpsertPayload {
  id?: number
  name?: string
  symbol?: string | null
  asset_class?: string
  sector_allocations?: SectorAllocation[]
  target_weight?: number | null
  exposures?: string[]
  strategy_tags?: string[]
  note?: string | null
  sector_change_reason?: string
}

export interface LinkChoices {
  copy_sectors: boolean
  copy_target: boolean
  copy_note: boolean
  reason: string
}

export interface ManagedPosition {
  account_id: number | null
  account_number: string | null
  company: string | null
  currency: string
  quantity: number | null
  market_value: number
}

export interface ManagedStock {
  revision: string
  positions: ManagedPosition[]
  target_weight: number | null
  note: string | null
  sector_allocations: SectorAllocation[]
  id: number
  name: string
  symbol: string | null
  symbol_key: string | null
  parent_id: number | null
  display_name: string | null
  asset_class: string
}

export interface StockReview {
  rows: {
    id: number
    revision: string
    source_revision: string
    target_revision: string | null
    symbol: string | null
    target_id: number | null
    reason: string
  }[]
  history: { stock_id: number; name: string; action: string; detail: string; changed_at: string }[]
}

export interface StockMaster {
  id: number
  name: string
  symbol: string
  exchange: string | null
  in_use: boolean
}

export interface StockAlias {
  broker: string
  alias_name: string
  stock_master_id: number
  symbol: string
  ambiguous: boolean
  affected: number
  source: string
}

export interface StockCatalog {
  usage: Record<number, number>
  listings: {
    stock_master_id: number | null; name: string; symbol: string; exchange: string | null
    source: string; verified: boolean; valid_from: string | null; valid_to: string | null
  }[]
  masters: StockMaster[]
  aliases: StockAlias[]
  events: (Pick<StockAlias, 'broker' | 'alias_name' | 'stock_master_id' | 'symbol' | 'source'> & {
    action: 'share' | 'stop'; changed_at: string
  })[]
}

export interface TickerQuote {
  symbol: string
  name: string
  price: number
  currency: string | null
  exchange: string | null
}

export interface AccountCreatePayload {
  company: string
  account_number: string
  account_type: Lowercase<AccountType>
}

export interface SaveAllocationResult {
  warnings: string[]
}

export interface SaveStocksAllocationResult {
  ids: number[]
  warnings: string[]
}

export interface UpsertStocksResult {
  saved: unknown[]
  warnings: string[]
}

export interface DeleteResult {
  deleted: string[]
}

export interface FamilyClassification {
  id: number
  name: string
  symbol: string | null
  asset_class: string
  sector_allocations: SectorAllocation[]
  target_weight: number | null
}

export interface StrategyTemplate {
  revision: string
  author: string | null
  mine: boolean
  shared_at: string | null
  strategy: {
    settings: StrategySettingsPatch
    asset_classes: AssetClassSavePayload[]
    sectors: { name: string; target_weight: number; description: string; benchmark_etfs: string[] | null }[]
    sector_groups: { name: string }[]
    stocks: { name: string; symbol: string | null; target_weight: number | null; sector_allocations: SectorAllocation[] }[]
  }
}

export interface TemplateOptions {
  include_notes: boolean
  include_stocks: boolean
}

export interface StrategyCopyResult {
  stocks_copied: number
  stocks_skipped: number
  warnings: string[]
}

async function requestJson<T>(method: 'GET' | 'POST' | 'DELETE', url: string, body?: unknown, view?: PortfolioView, signal?: AbortSignal): Promise<T> {
  const res = await portfolioFetch(url, {
    method,
    signal,
    headers: { 'Content-Type': 'application/json', Accept: 'application/json', ...(view && { 'X-Portfolio-View': view }) },
    body: JSON.stringify(body),
  })
  if (!res.ok) {
    const text = await res.text()
    throw new Error(text || `${res.status} ${res.statusText}`)
  }
  return res.status === 204 ? undefined as T : await res.json() as T
}

export const api = {
  dashboard: (view: PortfolioView, includeHoldings: boolean) =>
    graphql<Dashboard>(view, DASHBOARD_QUERY, { changeLimit: 20, includeHoldings }),
  searchEtfs: async (view: PortfolioView, query: string, signal: AbortSignal) => {
    const data = await graphql<{ etfBenchmarks: EtfSearch }>(view, /* GraphQL */ `
      query FindEtfs($query: String!) {
        etfBenchmarks(query: $query) {
          benchmarks { symbol name market objective }
          unavailable
        }
      }`, { query }, signal)
    return data.etfBenchmarks
  },
  etfListings: async (view: PortfolioView, symbols: string[], signal: AbortSignal) => {
    const data = await graphql<{ etfListings: { symbol: string; name: string }[] }>(view, /* GraphQL */ `
      query EtfListings($symbols: [String!]!) {
        etfListings(symbols: $symbols) { symbol name }
      }`, { symbols }, signal)
    return data.etfListings
  },
  sectorMarketCaps: async (view: PortfolioView, sectorId: number, signal: AbortSignal) => {
    const data = await graphql<{ sectorMarketCaps: SectorMarketCaps }>(view, /* GraphQL */ `
      query MarketCaps($sectorId: Int!) {
        sectorMarketCaps(sectorId: $sectorId) {
          coverage fullCoverage incomplete
          rows {
            stockIds marketCapKrw asOf marketCapWeight holdingWeight diffPp multiple fullDiffPp fullMultiple
            holding { fullValueKrw allocatedValueKrw allocationPct fullWeight }
          }
        }
      }`, { sectorId }, signal)
    return data.sectorMarketCaps
  },
  sectorEtf: async (view: PortfolioView, sectorId: number, symbol: string, signal: AbortSignal) => {
    const data = await graphql<{ sectorEtf: SectorEtf }>(view, /* GraphQL */ `
      query CompareEtf($sectorId: Int!, $symbol: String!) {
        sectorEtf(sectorId: $sectorId, symbol: $symbol) {
          symbol name source sourceUrl asOf
          rows {
            name symbol etfWeight currentSectorWeight currentDiffPp fullDiffPp matchStatus held trackedStockId providerName unresolvedIds
            holding { fullValueKrw allocatedValueKrw allocationPct fullWeight }
          }
        }
      }`, { sectorId, symbol }, signal)
    return data.sectorEtf
  },
  watchEtfStock: (view: PortfolioView, sectorId: number, etf: string, symbol: string, reviewed: number[]) =>
    requestJson<{ id: number }>('POST', `/api/sectors/${sectorId}/watchlist`, { etf, symbol, reviewed }, view),
  createAccount: (account: AccountCreatePayload) =>
    requestJson<unknown>('POST', '/api/accounts', { accounts: [{ ...account, create_only: true }] }),
  deleteAccount: (id: number) => requestJson<DeleteResult>('DELETE', '/api/accounts', { ids: [id] }),
  familyClassifications: () => requestJson<FamilyClassification[]>('GET', '/api/allocation/family-classifications'),
  forgetFamilyClassification: (id: number) => requestJson<void>('DELETE', `/api/allocation/family-classifications/${id}`),
  strategyTemplates: () => requestJson<StrategyTemplate[]>('GET', '/api/strategy/templates'),
  shareStrategy: (options: TemplateOptions) => requestJson<void>('POST', '/api/family/strategy', options),
  unshareStrategy: () => requestJson<void>('DELETE', '/api/family/strategy'),
  copyStrategy: (revision: string, options: TemplateOptions) =>
    requestJson<StrategyCopyResult>('POST', '/api/strategy/copy', { revision, ...options }),
  saveStrategySettings: (patch: StrategySettingsPatch) =>
    requestJson<unknown>('POST', '/api/strategy/settings', patch),
  saveAssetClasses: (payload: { upsert: AssetClassSavePayload[]; delete: string[] }) =>
    requestJson<SaveAllocationResult>('POST', '/api/allocation/asset-classes', payload),
  saveSectors: (payload: { upsert: SectorSavePayload[]; delete_ids: number[] }) =>
    requestJson<SaveAllocationResult>('POST', '/api/allocation/sectors', payload),
  saveStocksAllocation: (view: PortfolioView, stocks: StockAllocationPayload[]) =>
    requestJson<SaveStocksAllocationResult>('POST', '/api/allocation/stocks', { stocks }, view),
  searchStocks: (view: PortfolioView, query: string, signal: AbortSignal) =>
    requestJson<StockSearchResult[]>('GET', `/api/stocks/search?${new URLSearchParams({ query })}`, undefined, view, signal),
  addWatchStock: (view: PortfolioView, code: string, reviewed: number[]) =>
    requestJson<{ id: number; name: string }>('POST', '/api/stocks/watchlist', { code, reviewed }, view),
  createStocks: (stocks: StockUpsertPayload[]) =>
    requestJson<UpsertStocksResult>('POST', '/api/stocks', { stocks, create_only: true }),
  recheckStocks: () => requestJson<StockReview>('GET', '/api/me/stocks/recheck'),
  applyRecheck: (items: { id: number; revision: string }[]) =>
    requestJson<{ applied: number[] }>('POST', '/api/me/stocks/recheck', items),
  managedStocks: () => requestJson<ManagedStock[]>('GET', '/api/me/stocks'),
  stockCatalog: (signal: AbortSignal) =>
    requestJson<StockCatalog>('GET', '/api/admin/stock-catalog', undefined, undefined, signal),
  createMaster: (value: StockMaster, confirm_reuse: boolean) =>
    requestJson<void>('POST', '/api/admin/stock-masters/create', { value, confirm_reuse }),
  updateMaster: (expected: StockMaster, value: StockMaster) =>
    requestJson<void>('POST', `/api/admin/stock-masters/${expected.id}`, { expected, value }),
  deleteMaster: (expected: StockMaster) =>
    requestJson<void>('DELETE', `/api/admin/stock-masters/${expected.id}`, { expected }),
  createAlias: (value: StockAlias) => requestJson<void>('POST', '/api/admin/stock-aliases/create', value),
  updateAlias: (expected: StockAlias, value: StockAlias) =>
    requestJson<void>('POST', '/api/admin/stock-aliases', { expected, value }),
  deleteAlias: (expected: StockAlias) =>
    requestJson<void>('DELETE', '/api/admin/stock-aliases', { expected }),
  checkTicker: (symbol: string) => requestJson<TickerQuote>('POST', '/api/me/stocks/ticker-quote', { symbol }),
  saveTicker: (stock: ManagedStock, symbol: string, share_broker: string | null) =>
    requestJson<TickerQuote>('POST', `/api/me/stocks/${stock.id}/ticker`, {
      symbol, share_broker, expected_symbol: stock.symbol, expected_revision: stock.revision,
    }),
  splitStock: (stock: ManagedStock, account_id: number) =>
    requestJson<{ id: number }>('POST', `/api/me/stocks/${stock.id}/split`, { account_id, expected_revision: stock.revision }),
  saveStockParent: (stock: ManagedStock, parent: ManagedStock | null, choices: LinkChoices, share_broker: string | null) =>
    requestJson<{ parent_id: number | null }>('POST', `/api/me/stocks/${stock.id}/parent`, {
      ...choices, share_broker, expected_revision: stock.revision, expected_target_revision: parent?.revision,
      parent_id: parent?.id ?? null, expected_parent_id: stock.parent_id, expected_parent_symbol: parent?.symbol ?? null,
    }),
  saveStockDisplayName: (stock: ManagedStock, display_name: string) =>
    requestJson<{ display_name: string | null }>('POST', `/api/me/stocks/${stock.id}/display-name`, {
      display_name, expected_revision: stock.revision, expected_display_name: stock.display_name, expected_symbol: stock.symbol,
    }),
  deleteStocks: (view: PortfolioView, ids: number[]) =>
    requestJson<DeleteResult>('DELETE', '/api/stocks', { ids }, view),
}
