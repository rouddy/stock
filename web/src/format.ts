import type { SectorAllocation } from './api'

export const SECTOR_WEIGHT_EPSILON = 1e-8

const int = new Intl.NumberFormat('ko-KR', { maximumFractionDigits: 0 })

const kstDateTime = new Intl.DateTimeFormat('ko-KR', {
  dateStyle: 'short', timeStyle: 'short', timeZone: 'Asia/Seoul',
})

export function fmtDateTimeKst(isoDate: string): string {
  return `${kstDateTime.format(new Date(isoDate))} KST`
}

/** 74728665 → "74,728,665원" */
export function fmtKrw(n: number): string {
  return `${int.format(n)}원`
}

/** 74728665 → "7,473만원", 123456789 → "1.23억원" */
export function fmtKrwCompact(n: number): string {
  const abs = Math.abs(n)
  if (abs >= 1e12) return `${fmtNum(n / 1e12, 2)}조원`
  if (abs >= 1e8) return `${(n / 1e8).toFixed(2)}억원`
  if (abs >= 1e4) return `${int.format(Math.round(n / 1e4))}만원`
  return fmtKrw(n)
}

export function fmtMultiple(n: number): string {
  return n > 0 && n < 0.01 ? '0.01배 미만' : `${fmtNum(n, 2)}배`
}

/** 부호 있는 원화: +857,248원 / -5,058,386원 */
export function fmtKrwSigned(n: number): string {
  const r = Math.round(n)
  return `${r > 0 ? '+' : r < 0 ? '−' : ''}${int.format(Math.abs(r))}원`
}

export function fmtPct(n: number, digits = 2): string {
  return `${n.toFixed(digits)}%`
}

/** 아주 작은 양의 비중을 미보유(0%)와 구별한다. */
export function fmtWeight(n: number): string {
  return n > 0 && n < 0.01 ? '<0.01%' : fmtPct(n)
}

export function fmtPctSigned(n: number, digits = 2): string {
  const r = Number(n.toFixed(digits))
  return `${r > 0 ? '+' : r < 0 ? '−' : ''}${Math.abs(r).toFixed(digits)}%`
}

export function fmtPp(n: number, digits = 2): string {
  const s = n.toFixed(digits)
  const zero = Number(s) === 0
  return `${!zero && n > 0 ? '+' : !zero && n < 0 ? '−' : ''}${Math.abs(Number(s)).toFixed(digits)}%p`
}

export function fmtNum(n: number, maxDigits = 4): string {
  return new Intl.NumberFormat('ko-KR', { maximumFractionDigits: maxDigits }).format(n)
}

export function fmtSectorAllocations(allocations: SectorAllocation[]): string {
  if (allocations.length === 0) return '미분류'
  const labels = allocations.map(({ sector, weight }) => `${sector} ${fmtNum(weight, 8)}%`)
  const remaining = 100 - allocations.reduce((sum, a) => sum + a.weight, 0)
  if (remaining > SECTOR_WEIGHT_EPSILON) labels.push(`미분류 ${fmtNum(remaining, 8)}%`)
  return labels.join(' · ')
}

const symbols: Record<string, string> = { KRW: '₩', USD: '$', JPY: '¥', EUR: '€', CNY: '¥', GBP: '£' }

export function fmtMoney(n: number, currency: string): string {
  const digits = currency === 'KRW' || currency === 'JPY' ? 0 : 2
  const body = new Intl.NumberFormat('ko-KR', { minimumFractionDigits: digits, maximumFractionDigits: digits }).format(n)
  const sym = symbols[currency]
  return sym ? `${sym}${body}` : `${body} ${currency}`
}

/** 축 최댓값을 보기 좋은 값으로 올림 */
export function niceMax(v: number): { max: number; step: number } {
  if (v <= 0) return { max: 10, step: 5 }
  const raw = v / 4
  const mag = 10 ** Math.floor(Math.log10(raw))
  const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((s) => s >= raw) ?? 10 * mag
  return { max: Math.ceil(v / step) * step, step }
}
