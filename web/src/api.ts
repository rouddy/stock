// Rocket 서버 GraphQL API(/api/graphql) 클라이언트.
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

export interface SectorView {
  id: number
  name: string
  description: string
  currentValue: number
  weightInEquity: number
  weightInTotal: number
  targetWeight: number
  targetWeightInTotal: number
  targetValue: number
  gapValue: number
  diffPp: number
  maxWeight: number | null
  tolerancePp: number
  status: Status
  holdings: string[]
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
  id: number
  company: string
  accountNumber: string
  accountType: AccountType
  accountTypeName: string
  updatedAt: string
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

export interface TopHolding {
  id: number
  holdingIds: number[]
  name: string
  sector: string | null
  valueKrw: number
  weight: number
}

export interface Summary {
  settings: Settings
  fxRates: FxRate[]
  totalValue: number
  equityValue: number
  holdingCount: number
  assetClasses: AssetClassView[]
  assetClassTargetSum: number
  sectors: SectorView[]
  sectorTargetSum: number
  unclassifiedEquityValue: number
  sectorGroups: SectorGroupView[]
  owners: OwnerView[]
  accounts: AccountView[]
  unassignedAccountValue: number
  exposures: TagView[]
  strategyTags: TagView[]
  topHoldings: TopHolding[]
  alerts: Alert[]
}

export interface HoldingView {
  id: number
  name: string
  symbol: string | null
  owner: string
  accountId: number | null
  account: string | null
  accountType: AccountType | null
  assetClass: string
  assetClassName: string
  sector: string | null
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
  holdingId: number
  holdingName: string
  fromSector: string | null
  toSector: string | null
  reason: string
  changedAt: string
}

export interface Dashboard {
  summary: Summary
  holdings: HoldingView[]
  sectorChanges: SectorChange[]
}

const DASHBOARD_QUERY = /* GraphQL */ `
  fragment Tag on TagView {
    tag
    value
    weight
    holdings
  }

  query Dashboard($changeLimit: Int!) {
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
      }
      sectorTargetSum
      unclassifiedEquityValue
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
        accountType
        accountTypeName
        updatedAt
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
        sector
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
    holdings {
      id
      name
      symbol
      owner
      accountId
      account
      accountType
      assetClass
      assetClassName
      sector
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
      holdingId
      holdingName
      fromSector
      toSector
      reason
      changedAt
    }
  }
`

interface GraphQLResponse<T> {
  data?: T | null
  errors?: { message: string }[]
}

async function graphql<T>(query: string, variables?: Record<string, unknown>): Promise<T> {
  const res = await fetch('/api/graphql', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
    body: JSON.stringify({ query, variables }),
  })
  if (!res.ok) throw new Error(`${res.status} ${res.statusText}`)
  const body = (await res.json()) as GraphQLResponse<T>
  if (body.errors?.length) throw new Error(body.errors.map((e) => e.message).join('; '))
  if (!body.data) throw new Error('빈 응답')
  return body.data
}

export const api = {
  dashboard: () => graphql<Dashboard>(DASHBOARD_QUERY, { changeLimit: 20 }),
}
