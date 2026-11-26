import type { AlertLevel, Status } from '../api'

type Tone = 'good' | 'warning' | 'serious' | 'critical' | 'info'

// 상태 색은 항상 아이콘 + 라벨과 함께 쓴다 (색만으로 의미를 전달하지 않음)
function Icon({ tone, kind }: { tone: Tone; kind: 'check' | 'up' | 'down' | 'alert' | 'info' }) {
  const color = `var(--status-${tone})`
  return (
    <svg className="status-icon" viewBox="0 0 12 12" aria-hidden="true">
      {kind === 'check' && <path d="M2 6.5 4.8 9 10 3.2" fill="none" stroke={color} strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />}
      {kind === 'up' && <path d="M6 1.5 11 10H1z" fill={color} />}
      {kind === 'down' && <path d="M6 10.5 1 2h10z" fill={color} />}
      {kind === 'alert' && (
        <>
          <circle cx="6" cy="6" r="5.5" fill={color} />
          <path d="M6 3v3.6" stroke="#fff" strokeWidth="1.6" strokeLinecap="round" />
          <circle cx="6" cy="8.8" r="0.9" fill="#fff" />
        </>
      )}
      {kind === 'info' && (
        <>
          <circle cx="6" cy="6" r="5" fill="none" stroke={color} strokeWidth="1.4" />
          <path d="M6 5.4v3.2" stroke={color} strokeWidth="1.4" strokeLinecap="round" />
          <circle cx="6" cy="3.6" r="0.8" fill={color} />
        </>
      )}
    </svg>
  )
}

const STATUS: Record<Status, { tone: Tone; kind: 'check' | 'up' | 'down' | 'alert'; label: string }> = {
  OK: { tone: 'good', kind: 'check', label: '적정' },
  OVER: { tone: 'serious', kind: 'up', label: '초과' },
  UNDER: { tone: 'warning', kind: 'down', label: '부족' },
  OVER_MAX: { tone: 'critical', kind: 'alert', label: '상한 초과' },
}

export function StatusBadge({ status }: { status: Status }) {
  const s = STATUS[status]
  return (
    <span className="status-badge">
      <Icon tone={s.tone} kind={s.kind} />
      {s.label}
    </span>
  )
}

const LEVEL: Record<AlertLevel, { tone: Tone; kind: 'alert' | 'up' | 'info'; label: string }> = {
  CRITICAL: { tone: 'critical', kind: 'alert', label: '위험' },
  WARNING: { tone: 'warning', kind: 'up', label: '주의' },
  INFO: { tone: 'info', kind: 'info', label: '참고' },
}

export function LevelBadge({ level }: { level: AlertLevel }) {
  const s = LEVEL[level]
  return (
    <span className="status-badge level">
      <Icon tone={s.tone} kind={s.kind} />
      {s.label}
    </span>
  )
}
