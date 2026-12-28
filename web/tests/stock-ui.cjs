// server의 chromium_stock_workflows 테스트가 실행한다. 표준 출력은 로컬 Rocket 요청에만 사용한다.
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const readline = require('node:readline')
const { chromium } = require('playwright')

const dist = path.resolve(__dirname, '../dist')
const fixture = file => path.resolve(__dirname, '../../server/tests/fixtures', file)
const incoming = readline.createInterface({ input: process.stdin })
const pending = new Map()
let seq = 0
incoming.on('line', line => {
  const { id, ...reply } = JSON.parse(line)
  pending.get(id)(reply)
  pending.delete(id)
})

async function forward(route, admin) {
  const req = route.request()
  const url = new URL(req.url())
  if (url.origin !== 'http://stock.test') return route.abort()
  if (!url.pathname.startsWith('/api/')) {
    const resource = url.pathname === '/' ? 'index.html' : url.pathname.slice(1)
    const file = path.resolve(dist, resource)
    if (file.startsWith(dist + path.sep) && fs.existsSync(file)) return route.fulfill({ path: file })
    return route.fulfill({ status: 404 })
  }
  const id = ++seq
  const message = {
    id, admin, path: url.pathname + url.search, method: req.method(), headers: req.headers(),
    body: (req.postDataBuffer() || Buffer.alloc(0)).toString('base64'),
  }
  const reply = new Promise(resolve => pending.set(id, resolve))
  process.stdout.write(JSON.stringify(message) + '\n')
  return route.fulfill(await reply)
}

const button = (page, name) => page.getByRole('button', { name, exact: true })
const tab = (page, name) => page.getByRole('tab', { name, exact: true })
const open = (page, hash) => page.goto(`http://stock.test/#${hash}`)
const seen = async (page, text) => page.getByText(text, { exact: false }).first().waitFor()
const snapshot = async (page, file) => {
  const size = await page.evaluate(() => [document.documentElement.scrollWidth, window.innerWidth])
  assert.ok(size[0] <= size[1] + 1, `${file} 가로 넘침 ${size}`)
  if (process.env.STOCK_UI_SNAPSHOT_DIR) await page.screenshot({
    path: path.join(process.env.STOCK_UI_SNAPSHOT_DIR, file + '.png'), fullPage: true,
  })
}

async function createPage(browser, admin, mobile) {
  const page = await browser.newPage({
    viewport: mobile ? { width: 390, height: 844 } : { width: 1280, height: 960 },
    locale: 'ko-KR', colorScheme: mobile ? 'dark' : 'light',
  })
  page.setDefaultTimeout(6000)
  page.on('pageerror', e => { console.error(e); process.exitCode = 1 })
  page.on('dialog', d => d.accept())
  await page.route('**/*', route => forward(route, admin))
  // 브라우저가 인코딩한 multipart 파일 본문도 로컬 요청 처리기에 전달한다.
  await page.addInitScript(() => {
    const original = window.fetch.bind(window)
    window.fetch = async (input, init) => {
      if (!(init?.body instanceof FormData)) return original(input, init)
      const req = new Request(input, init)
      return original(input, { ...init, headers: req.headers, body: await req.arrayBuffer() })
    }
  })
  return page
}

async function preview(page, file, rate = false) {
  await page.locator('input[type=file][accept*="xlsx"]').setInputFiles(fixture(file))
  if (rate) {
    await page.getByLabel('USD 1단위당 원화 환율').fill('1500')
    await button(page, '환율 입력 후 미리보기').click()
  }
  await button(page, '잔고 반영').waitFor()
}

async function save(page) {
  await button(page, '잔고 반영').click()
  await seen(page, '가져오기 완료')
}

async function workflows(browser) {
  const page = await createPage(browser, false, false)
  await open(page, 'settings?tab=import')
  await preview(page, 'kb_cohr.xlsx', true)
  await snapshot(page, 'preview')
  await button(page, '취소').click()
  await preview(page, 'kb_cohr.xlsx', true)
  await save(page)
  await button(page, '종목 관리 열기').click()
  await button(page, '코히어런트 티커 등록').click()
  await page.getByLabel('네이버 종목명').fill('COHR')
  await button(page, '종목명 검색').click()
  await button(page, '대표 종목으로 선택').click()
  await seen(page, '대표 메모')
  await page.getByLabel('목표 비중 적용').selectOption('copy')
  assert.equal(await button(page, '연결 저장').isDisabled(), true)
  await page.getByLabel('설정 복사 사유').fill('원본 선택')
  assert.equal(await button(page, '연결 저장').isDisabled(), false)
  await page.getByLabel('목표 비중 적용').selectOption('keep')
  await snapshot(page, 'comparison')
  assert.equal(await page.getByLabel('원본명 공유 범위').count(), 0)
  await button(page, '연결 저장').click()
  await seen(page, '연결을 저장했습니다')
  await button(page, '미확인 재검사 · 이력').click()
  await seen(page, '미확인 보유 주식 0건')
  await page.getByText('최근 가져오기·정정 이력').click()
  await seen(page, '대표 연결')
  console.error('UI S01, S07, S11. 취소와 재업로드, 대표 연결, 이력 확인')
  await tab(page, '엑셀 가져오기').click()
  await preview(page, 'kb_cohr_code.xlsx')
  await seen(page, '갱신 1')
  await save(page)
  await preview(page, 'kb_marvell.xlsx')
  await save(page)
  await button(page, '종목 관리 열기').click()
  await button(page, '마벨 테크놀로지 그룹 티커 등록').click()
  await page.getByLabel('네이버 종목명').fill('마벨')
  await button(page, '종목명 검색').click()
  await button(page, '이 티커 선택').click()
  await button(page, '네이버 시세 확인').click()
  await seen(page, '100 USD')
  await snapshot(page, 'quote')
  await button(page, '티커 저장').click()
  await seen(page, 'MRVL 저장 완료')
  console.error('UI S02, S04. 이름 검색·시세 확인·티커 저장 및 코드 재가져오기')
  await open(page, 'sectors?sector=1')
  await page.locator('#comparison-tab-XSCEN').click()
  await seen(page, 'ETF 원문 · 코히어런트 주식')
  await snapshot(page, 'etf')
  await button(page, 'SXTC 관심종목 추가').click()
  await seen(page, 'SXTC 추가 완료')
  console.error('UI S03. ETF 원문 및 신규 관심종목')
  const mobile = await createPage(browser, true, true)
  await open(mobile, 'settings?tab=tickers')
  await button(mobile, '별칭').click()
  await button(mobile, '별칭 추가').click()
  await mobile.getByLabel('별칭', { exact: true }).fill('검증용 표기')
  await mobile.getByLabel('증권사', { exact: true }).fill('KB증권')
  await button(mobile, '별칭 저장').click()
  await seen(mobile, '별칭을 추가했습니다')
  await snapshot(mobile, 'admin-mobile')
  await button(mobile, 'KB증권 · 검증용 표기 → COHR 삭제').click()
  await seen(mobile, '삭제 완료')
  await button(mobile, '내 원장').click()
  await tab(mobile, '엑셀 가져오기').click()
  await preview(mobile, 'kb_numeric.xlsx', true)
  await seen(mobile, '4행 합계')
  await seen(mobile, '수량 4')
  assert.equal(await button(mobile, '잔고 반영').isDisabled(), true)
  await mobile.getByLabel('중복·충돌 또는 삭제 예정 잔고를 확인했습니다.').check()
  assert.equal(await button(mobile, '잔고 반영').isDisabled(), false)
  assert.equal(await mobile.locator('.import-preview .table-wrap').evaluate(el => el.scrollWidth <= el.clientWidth), true)
  await snapshot(mobile, 'preview-mobile')
  await button(mobile, '취소').click()
  console.error('UI S08, S12, S13. 모바일 관리자 별칭 등록·중지와 중복 확인')
  await preview(mobile, 'kb_cohr.xlsx', true)
  await save(mobile)
  await button(mobile, '종목 관리 열기').click()
  await button(mobile, '미확인 재검사 · 이력').click()
  await seen(mobile, '일치하는 공유 별칭이 없습니다')
  assert.equal(await mobile.getByLabel('코히어런트 적용').isDisabled(), true)
  await button(mobile, '별칭').click()
  await button(mobile, '별칭 추가').click()
  await mobile.getByLabel('별칭', { exact: true }).fill('코히어런트')
  await mobile.getByLabel('증권사', { exact: true }).fill('KB증권')
  await button(mobile, '별칭 저장').click()
  await seen(mobile, '별칭을 추가했습니다')
  await button(mobile, '내 원장').click()
  await button(mobile, '미확인 재검사 · 이력').click()
  await seen(mobile, '대표 설정을 유지하고 연결')
  await mobile.getByLabel('코히어런트 적용').check()
  await snapshot(mobile, 'recheck-mobile')
  await button(mobile, '선택한 1건 반영').click()
  await seen(mobile, '재검사에서 선택한 1개 원본을 반영했습니다.')
  console.error('UI S07. 뒤늦게 추가한 별칭으로 재검사하고 선택한 원본만 연결')
}

;(async () => {
  const browser = await chromium.launch({ headless: true })
  try {
    await workflows(browser)
  } catch (e) {
    console.error(e)
    for (const context of browser.contexts()) for (const page of context.pages()) {
      console.error((await page.locator('body').innerText()).slice(0, 1500))
      if (process.env.STOCK_UI_SNAPSHOT_DIR) await page.screenshot({
        path: path.join(process.env.STOCK_UI_SNAPSHOT_DIR, 'failure.png'), fullPage: true,
      })
    }
    process.exitCode = 1
  } finally {
    await browser.close()
    incoming.close()
    process.stdin.unref()
  }
})().catch(e => { console.error(e); process.exit(1) })
