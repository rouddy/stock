-- 공통 종목은 상장 코드로 식별하고, 잔고와 전략은 기존 원장별 ID를 유지한다.
CREATE TABLE stock_master (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    symbol TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK (length(trim(symbol)) > 0),
    exchange TEXT
);

-- 같은 이름에 여러 상장 종목이 있을 수 있다. 증권사가 빈 문자열이면 공통 별칭이다.
CREATE TABLE stock_aliases (
    broker TEXT NOT NULL COLLATE NOCASE,
    alias_name TEXT NOT NULL COLLATE NOCASE,
    stock_master_id INTEGER NOT NULL REFERENCES stock_master(id),
    PRIMARY KEY (broker, alias_name, stock_master_id)
);

CREATE TEMP TABLE legacy_stock_identities AS
    SELECT portfolio_id, id, name, symbol, parent_id, display_name, asset_class, family_only
    FROM portfolio_stocks;
CREATE TEMP TABLE saved_holdings AS SELECT * FROM portfolio_holdings;
CREATE TEMP TABLE saved_quotes AS SELECT * FROM stock_quotes;
CREATE TEMP TABLE saved_allocations AS SELECT * FROM portfolio_stock_sector_allocations;
DELETE FROM portfolio_holdings;
DELETE FROM stock_quotes;
DELETE FROM portfolio_stock_sector_allocations;

CREATE TABLE new_portfolio_stocks (
    portfolio_id INTEGER NOT NULL REFERENCES portfolios(id),
    id INTEGER NOT NULL,
    stock_master_id INTEGER REFERENCES stock_master(id),
    asset_class TEXT NOT NULL,
    target_weight REAL, exposures TEXT NOT NULL DEFAULT '[]',
    strategy_tags TEXT NOT NULL DEFAULT '[]', note TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    family_only BOOLEAN NOT NULL DEFAULT FALSE CHECK (family_only IN (0,1)),
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, stock_master_id),
    FOREIGN KEY (portfolio_id, asset_class) REFERENCES portfolio_asset_classes(portfolio_id, code) ON UPDATE CASCADE
);
INSERT INTO new_portfolio_stocks
    (portfolio_id, id, asset_class, target_weight, exposures, strategy_tags, note, created_at, updated_at, family_only)
    SELECT portfolio_id, id, asset_class, target_weight, exposures, strategy_tags, note, created_at, updated_at, family_only
    FROM portfolio_stocks;
DROP TABLE portfolio_stocks;
ALTER TABLE new_portfolio_stocks RENAME TO portfolio_stocks;
CREATE INDEX portfolio_stocks_asset_class ON portfolio_stocks(portfolio_id, asset_class);
CREATE INDEX portfolio_stocks_master ON portfolio_stocks(stock_master_id);

INSERT INTO portfolio_holdings SELECT * FROM saved_holdings;
INSERT INTO stock_quotes SELECT * FROM saved_quotes;
INSERT INTO portfolio_stock_sector_allocations SELECT * FROM saved_allocations;
DROP TABLE saved_holdings;
DROP TABLE saved_quotes;
DROP TABLE saved_allocations;

-- 미확인 원본, 증권사 표기와 기존 연결의 복원에 필요한 정보만 원장별로 둔다.
CREATE TABLE portfolio_stock_sources (
    portfolio_id INTEGER NOT NULL,
    stock_id INTEGER NOT NULL,
    original_name TEXT,
    original_symbol TEXT,
    display_name TEXT,
    alias_master_id INTEGER,
    auto_match BOOLEAN NOT NULL DEFAULT TRUE CHECK (auto_match IN (0,1)),
    CHECK (original_name IS NOT NULL OR original_symbol IS NOT NULL OR display_name IS NOT NULL),
    PRIMARY KEY (portfolio_id, stock_id),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, alias_master_id) REFERENCES portfolio_stocks(portfolio_id, stock_master_id) ON UPDATE CASCADE
);
CREATE INDEX portfolio_sources_alias ON portfolio_stock_sources(portfolio_id, alias_master_id);
