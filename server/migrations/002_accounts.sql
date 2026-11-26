-- 증권 계좌. 같은 종목을 여러 계좌에 나눠 보유하면 holdings에 계좌마다 한 행씩 둔다.
CREATE TABLE accounts (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    company        TEXT NOT NULL COLLATE NOCASE,  -- 증권회사 (예: 미래에셋증권)
    account_number TEXT NOT NULL,                 -- 계좌번호 (입력한 형식 그대로, 예: 123-45-678901)
    -- 계좌 종류: 종합 / ISA / 연금저축 / CMA / 금거래
    account_type   TEXT NOT NULL CHECK (account_type IN ('general', 'isa', 'pension_savings', 'cma', 'gold')),
    created_at     TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at     TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE (company, account_number)
);

-- 종목 → 계좌. NULL = 계좌 미지정 (은행 예금·실물 금처럼 증권 계좌 밖에 있는 자산 포함).
-- 종목이 남아 있는 계좌는 지울 수 없다 (NO ACTION). 기존 종목은 모두 NULL로 시작한다.
ALTER TABLE holdings ADD COLUMN account_id INTEGER REFERENCES accounts(id);
CREATE INDEX idx_holdings_account ON holdings(account_id);
