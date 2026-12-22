import { createContext, useCallback, useContext, useEffect, useMemo, useState, type FocusEvent, type PointerEvent, type ReactNode } from 'react'

interface TipState {
  x: number
  y: number
  content: ReactNode
}

interface TipApi {
  show: (x: number, y: number, content: ReactNode) => void
  hide: () => void
}

const TipContext = createContext<TipApi>({ show: () => {}, hide: () => {} })

export function TooltipProvider({ children }: { children: ReactNode }) {
  const [tip, setTip] = useState<TipState | null>(null)
  const show = useCallback((x: number, y: number, content: ReactNode) => setTip({ x, y, content }), [])
  const hide = useCallback(() => setTip(null), [])
  const api = useMemo(() => ({ show, hide }), [show, hide])

  // 화면 오른쪽/아래 끝에서는 포인터 반대편으로 뒤집는다
  const flipX = tip ? tip.x > window.innerWidth - 300 : false
  const flipY = tip ? tip.y > window.innerHeight - 200 : false

  return (
    <TipContext.Provider value={api}>
      {children}
      {tip && (
        <div
          className="tooltip"
          role="tooltip"
          style={{
            left: flipX ? undefined : tip.x + 14,
            right: flipX ? window.innerWidth - tip.x + 14 : undefined,
            top: flipY ? undefined : tip.y + 14,
            bottom: flipY ? window.innerHeight - tip.y + 14 : undefined,
          }}
        >
          {tip.content}
        </div>
      )}
    </TipContext.Provider>
  )
}

/** 마크에 붙이는 hover + 키보드 focus 툴팁 props */
export function useTip() {
  const { show, hide } = useContext(TipContext)
  // 링크로 화면이 바뀌면 마우스가 나가기 전에 차트 자체가 사라질 수 있다.
  useEffect(() => hide, [hide])
  return useCallback(
    (content: ReactNode) => ({
      tabIndex: 0,
      onPointerMove: (e: PointerEvent) => show(e.clientX, e.clientY, content),
      onPointerLeave: hide,
      onFocus: (e: FocusEvent<HTMLElement>) => {
        const r = e.currentTarget.getBoundingClientRect()
        show(r.left + Math.min(r.width, 200) / 2, r.bottom, content)
      },
      onBlur: hide,
    }),
    [show, hide],
  )
}

/** 값이 먼저(강조), 이름은 보조 */
export function TipRows({ title, rows }: { title: string; rows: { label: string; value: string; key?: string }[] }) {
  return (
    <div className="tip-body">
      <div className="tip-title">{title}</div>
      {rows.map((r) => (
        <div className="tip-row" key={r.key ?? r.label}>
          <strong>{r.value}</strong>
          <span>{r.label}</span>
        </div>
      ))}
    </div>
  )
}
