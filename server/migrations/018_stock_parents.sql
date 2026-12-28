-- SQLite에서 같은 원장 안의 복합 외래 키를 추가하려면 종목 테이블을 다시 만들어야 한다.
-- 참조 행과 ON DELETE CASCADE 대상은 같은 트랜잭션 안에서 그대로 복원한다.
CREATE TEMP TABLE saved_holdings AS SELECT * FROM portfolio_holdings;
CREATE TEMP TABLE saved_quotes AS SELECT * FROM stock_quotes;
CREATE TEMP TABLE saved_allocations AS SELECT * FROM portfolio_stock_sector_allocations;
DELETE FROM portfolio_holdings;
DELETE FROM stock_quotes;
DELETE FROM portfolio_stock_sector_allocations;

CREATE TABLE new_portfolio_stocks (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, name TEXT NOT NULL, symbol TEXT COLLATE NOCASE,
    asset_class TEXT NOT NULL, sector_id INTEGER,
    target_weight REAL, exposures TEXT NOT NULL DEFAULT '[]',
    strategy_tags TEXT NOT NULL DEFAULT '[]', note TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    family_only BOOLEAN NOT NULL DEFAULT FALSE CHECK (family_only IN (0,1)),
    parent_id INTEGER, display_name TEXT,
    PRIMARY KEY (portfolio_id, id),
    CHECK (parent_id IS NULL OR (parent_id <> id AND symbol IS NULL AND NOT family_only)),
    CHECK (display_name IS NULL OR symbol IS NOT NULL),
    FOREIGN KEY (portfolio_id, parent_id) REFERENCES new_portfolio_stocks(portfolio_id, id),
    FOREIGN KEY (portfolio_id, asset_class) REFERENCES portfolio_asset_classes(portfolio_id, code) ON UPDATE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);
INSERT INTO new_portfolio_stocks (portfolio_id, id, name, symbol, asset_class, sector_id,
    target_weight, exposures, strategy_tags, note, created_at, updated_at, family_only)
SELECT portfolio_id, id, name, symbol, asset_class, sector_id,
    target_weight, exposures, strategy_tags, note, created_at, updated_at, family_only
FROM portfolio_stocks;
DROP TABLE portfolio_stocks;
ALTER TABLE new_portfolio_stocks RENAME TO portfolio_stocks;
CREATE UNIQUE INDEX portfolio_stocks_symbol ON portfolio_stocks(portfolio_id, symbol) WHERE symbol IS NOT NULL;
CREATE UNIQUE INDEX portfolio_stocks_name_nosym ON portfolio_stocks(portfolio_id, name COLLATE NOCASE) WHERE symbol IS NULL;
CREATE INDEX portfolio_stocks_asset_class ON portfolio_stocks(portfolio_id, asset_class);
CREATE INDEX portfolio_stocks_sector ON portfolio_stocks(portfolio_id, sector_id);
CREATE INDEX portfolio_stocks_parent ON portfolio_stocks(portfolio_id, parent_id);

INSERT INTO portfolio_holdings SELECT * FROM saved_holdings;
INSERT INTO stock_quotes SELECT * FROM saved_quotes;
INSERT INTO portfolio_stock_sector_allocations SELECT * FROM saved_allocations;
DROP TABLE saved_holdings;
DROP TABLE saved_quotes;
DROP TABLE saved_allocations;

-- 종목코드가 없는 상태에서도 해당 API가 가져온 잔고만 다음 동기화에서 교체한다.
ALTER TABLE portfolio_holdings ADD COLUMN api_provider TEXT;
