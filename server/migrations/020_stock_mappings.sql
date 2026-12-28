-- 원장 종목 하나에 계좌별 원문을 여러 개 보존한다. 코드 없는 관측은 빈 문자열로 구분한다.
CREATE TABLE portfolio_stock_mappings (
    id INTEGER PRIMARY KEY,
    portfolio_id INTEGER NOT NULL,
    account_id INTEGER NOT NULL,
    stock_id INTEGER NOT NULL,
    currency TEXT NOT NULL,
    raw_name TEXT NOT NULL COLLATE NOCASE,
    raw_symbol TEXT NOT NULL DEFAULT '' COLLATE NOCASE,
    market TEXT,
    source TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('observed','confirmed','blocked','conflict')),
    evidence TEXT NOT NULL,
    confirmed_at TEXT,
    last_seen_at TEXT NOT NULL,
    UNIQUE (portfolio_id, account_id, currency, raw_name, raw_symbol, stock_id),
    FOREIGN KEY (portfolio_id, account_id) REFERENCES portfolio_accounts(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE
);
CREATE INDEX portfolio_mappings_stock ON portfolio_stock_mappings(portfolio_id, stock_id);
