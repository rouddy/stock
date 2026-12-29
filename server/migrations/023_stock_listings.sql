-- 종목의 정규 코드와 시장이 유효했던 기간을 보존한다. 이관 당시의 시작일은 알 수 없다.
CREATE TABLE stock_listings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    stock_master_id INTEGER REFERENCES stock_master(id) ON DELETE SET NULL,
    active_master_id INTEGER UNIQUE,
    name TEXT NOT NULL,
    symbol TEXT NOT NULL,
    code_key TEXT NOT NULL COLLATE NOCASE,
    exchange TEXT,
    source TEXT NOT NULL,
    verified BOOLEAN NOT NULL CHECK (verified IN (0,1)),
    valid_from TEXT,
    valid_to TEXT,
    CHECK ((valid_to IS NULL AND active_master_id IS NOT NULL AND active_master_id=stock_master_id)
        OR (valid_to IS NOT NULL AND active_master_id IS NULL))
);
CREATE INDEX listing_code ON stock_listings(code_key,valid_to);
CREATE INDEX listing_master ON stock_listings(stock_master_id,id);
