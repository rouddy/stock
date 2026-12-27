import { useEffect, useState } from 'react'
import { api, type Dashboard, type FamilyClassification } from '../api'
import { fmtNum, fmtSectorAllocations } from '../format'

export function FamilyClassifications({ data, dirty, onSaved }: {
  data: Dashboard
  dirty: boolean
  onSaved: () => Promise<void>
}) {
  const [items, setItems] = useState<FamilyClassification[]>([])
  const [error, setError] = useState('')
  const [deleting, setDeleting] = useState(false)
  const [notice, setNotice] = useState('')
  useEffect(() => {
    let cancelled = false
    void api.familyClassifications().then(rows => {
      if (cancelled) return
      setItems(rows)
      setError('')
    }).catch(e => {
      if (!cancelled) setError(e instanceof Error ? e.message : String(e))
    })
    return () => { cancelled = true }
  }, [data])

  async function forget(item: FamilyClassification) {
    if (!window.confirm(`‘${item.name}’에 저장한 내 가족 종목 분류와 목표를 지울까요? 계좌와 잔고, 다른 구성원의 전략은 유지됩니다.`)) return
    setDeleting(true)
    setError('')
    setNotice('')
    try {
      await api.forgetFamilyClassification(item.id)
      setItems(prev => prev.filter(row => row.id !== item.id))
      setNotice(`‘${item.name}’에 저장한 내 분류와 목표를 지웠습니다.`)
      await onSaved()
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e))
    } finally {
      setDeleting(false)
    }
  }

  return <>
    {!!items.length && <details className="card family-classifications">
      <summary>저장한 가족 종목 분류 관리 · {items.length}개</summary>
      <p className="card-sub">가족이 매도하거나 탈퇴해도 내가 저장한 분류는 남습니다. 내 보유 종목이나 관심 종목으로 전환된 항목은 여기서 제외됩니다.</p>
      {dirty && <p className="card-sub">자산배분 변경을 저장하거나 되돌린 뒤 분류를 지울 수 있습니다.</p>}
      <ul>
        {items.map(item => <li key={item.id}>
          <div>
            <strong>{item.name}</strong>{item.symbol && <span className="chip">{item.symbol}</span>}
            <div className="card-sub">
              {data.strategy.assetClasses.find(a => a.code === item.asset_class)?.name ?? item.asset_class}
              {item.asset_class === 'equity' && ' · ' + fmtSectorAllocations(item.sector_allocations)}
              {item.target_weight != null && ' · 목표 ' + fmtNum(item.target_weight, 4) + '%'}
            </div>
          </div>
          <button className="button sm danger" disabled={dirty || deleting} onClick={() => void forget(item)}
            aria-label={item.name + ' 분류 지우기'}>분류 지우기</button>
        </li>)}
      </ul>
    </details>}
    {notice && <p role="status">{notice}</p>}
    {error && <p role="alert" className="error-banner">{error}</p>}
  </>
}
