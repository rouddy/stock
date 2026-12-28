import { useRef, useState } from 'react'
import { portfolioFetch } from '../api'
import { Card } from './Cards'

export function HoldingsImport({ onSaved, onManageStocks }: { onSaved: () => Promise<void>; onManageStocks?: () => void }) {
  const [importStatus, setImportStatus] = useState<string | null>(null)
  const [unresolved, setUnresolved] = useState<string[]>([])
  const [importing, setImporting] = useState(false)
  const [pendingImport, setPendingImport] = useState<{ file: File; currencies: string[] } | null>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)

  const importFile = async (file: File, fxRates?: Record<string, number>) => {
    setImporting(true)
    setImportStatus(null)
    setUnresolved([])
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
        unresolved_stocks?: string[]
        warnings: string[]
      }
      const accSummaries = data.accounts
        .map(
          (a) =>
            `${a.company} ${a.account_number}: ${a.total}개 종목 (신규 ${a.inserted}, 갱신 ${a.updated}, 삭제 ${a.deleted})`,
        )
        .join(' · ')
      setPendingImport(null)
      setUnresolved(data.unresolved_stocks ?? [])
      setImportStatus(`[${data.broker_format}] 가져오기 완료: ${accSummaries}`)
      await onSaved()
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

  return (
    <Card title="내 계좌 엑셀 가져오기" sub="증권사 잔고 파일로 보유 종목을 갱신합니다. KB증권은 XLSX·CSV, 미래에셋증권은 XLS 형식을 지원합니다.">
      <input ref={fileInputRef} type="file" accept=".xlsx,.xls,.csv" hidden onChange={handleFileChange} />
      <button type="button" className="button primary" onClick={() => fileInputRef.current?.click()} disabled={importing}>
        {importing ? '엑셀 가져오는 중…' : '엑셀 파일 선택'}
      </button>
      {importStatus && (
        <div role={importStatus.startsWith('오류') ? 'alert' : 'status'} className={importStatus.startsWith('오류') ? 'error-banner' : 'meta'}>
          {importStatus}
        </div>
      )}
      {unresolved.length > 0 && (
        <div className="notice-banner" role="status">
          티커를 확인하지 못한 주식을 원본명으로 보관했습니다. {unresolved.join(', ')}
          {onManageStocks && <button type="button" className="button sm" onClick={onManageStocks}>종목 관리 열기</button>}
        </div>
      )}
      {pendingImport && (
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
    </Card>
  )
}
