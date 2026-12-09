-- Default (CLI/legacy owner): id 0. Personal portfolios use their owner's user ID.
-- Existing row IDs remain local to their portfolio; composite foreign keys preserve that scope.
CREATE TABLE IF NOT EXISTS portfolios (
    id INTEGER PRIMARY KEY,
    user_id INTEGER UNIQUE REFERENCES users(id),
    account_seq INTEGER NOT NULL DEFAULT 0,
    stock_seq INTEGER NOT NULL DEFAULT 0,
    holding_seq INTEGER NOT NULL DEFAULT 0,
    sector_seq INTEGER NOT NULL DEFAULT 0,
    sector_group_seq INTEGER NOT NULL DEFAULT 0,
    sector_change_seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS portfolio_settings (
    portfolio_id INTEGER NOT NULL,
    title TEXT NOT NULL DEFAULT '가족 포트폴리오',
    base_currency TEXT NOT NULL DEFAULT 'KRW',
    valuation_date TEXT, strategy_revised_at TEXT,
    single_holding_max_weight REAL NOT NULL DEFAULT 30,
    holding_buy_stop_pp REAL NOT NULL DEFAULT 3,
    holding_rebalance_pp REAL NOT NULL DEFAULT 5,
    rebalance_band_pp REAL NOT NULL DEFAULT 5,
    notes TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (portfolio_id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_fx_rates (
    portfolio_id INTEGER NOT NULL,
    currency TEXT NOT NULL,
    rate REAL NOT NULL CHECK (rate > 0),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (portfolio_id, currency),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_asset_classes (
    portfolio_id INTEGER NOT NULL,
    code TEXT NOT NULL, name TEXT NOT NULL,
    target_weight REAL NOT NULL DEFAULT 0, tolerance_pp REAL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (portfolio_id, code),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_sectors (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, name TEXT COLLATE NOCASE NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    target_weight REAL NOT NULL DEFAULT 0,
    max_weight REAL, tolerance_pp REAL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, name),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_sector_groups (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, name TEXT COLLATE NOCASE NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    target_weight REAL, max_weight REAL,
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, name),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_sector_group_members (
    portfolio_id INTEGER NOT NULL,
    group_id INTEGER NOT NULL, sector_id INTEGER NOT NULL,
    PRIMARY KEY (portfolio_id, group_id, sector_id),
    FOREIGN KEY (portfolio_id, group_id) REFERENCES portfolio_sector_groups(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_accounts (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, company TEXT COLLATE NOCASE NOT NULL,
    account_number TEXT NOT NULL,
    account_type TEXT NOT NULL CHECK (account_type IN ('general','isa','pension_savings','cma','gold')),
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, company, account_number),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_stocks (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, name TEXT NOT NULL, symbol TEXT COLLATE NOCASE,
    asset_class TEXT NOT NULL, sector_id INTEGER,
    target_weight REAL, exposures TEXT NOT NULL DEFAULT '[]',
    strategy_tags TEXT NOT NULL DEFAULT '[]', note TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (portfolio_id, id),
    FOREIGN KEY (portfolio_id, asset_class) REFERENCES portfolio_asset_classes(portfolio_id, code) ON UPDATE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_holdings (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, stock_id INTEGER NOT NULL, owner TEXT NOT NULL DEFAULT '가족',
    account_id INTEGER, currency TEXT NOT NULL,
    quantity REAL, price REAL, market_value REAL NOT NULL,
    cost_basis REAL, purchase_amount REAL, unrealized_gain REAL, return_rate REAL,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (portfolio_id, id),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id),
    FOREIGN KEY (portfolio_id, account_id) REFERENCES portfolio_accounts(portfolio_id, id),
    FOREIGN KEY (portfolio_id, currency) REFERENCES portfolio_fx_rates(portfolio_id, currency),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_sector_changes (
    portfolio_id INTEGER NOT NULL,
    id INTEGER NOT NULL, stock_id INTEGER NOT NULL, stock_name TEXT NOT NULL,
    from_sector TEXT, to_sector TEXT, reason TEXT NOT NULL,
    changed_at TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (portfolio_id, id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE TABLE IF NOT EXISTS portfolio_kb_connection (
    portfolio_id INTEGER NOT NULL,
    sealed BLOB NOT NULL, verified_at TEXT NOT NULL,
    PRIMARY KEY (portfolio_id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
);

CREATE UNIQUE INDEX IF NOT EXISTS portfolio_stocks_symbol ON portfolio_stocks(portfolio_id, symbol) WHERE symbol IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS portfolio_stocks_name_nosym ON portfolio_stocks(portfolio_id, name COLLATE NOCASE) WHERE symbol IS NULL;

CREATE INDEX IF NOT EXISTS portfolio_stocks_asset_class ON portfolio_stocks(portfolio_id, asset_class);

CREATE INDEX IF NOT EXISTS portfolio_stocks_sector ON portfolio_stocks(portfolio_id, sector_id);

CREATE INDEX IF NOT EXISTS portfolio_holdings_stock ON portfolio_holdings(portfolio_id, stock_id);

CREATE INDEX IF NOT EXISTS portfolio_holdings_account ON portfolio_holdings(portfolio_id, account_id);

CREATE INDEX IF NOT EXISTS portfolio_holdings_currency ON portfolio_holdings(portfolio_id, currency);

CREATE INDEX IF NOT EXISTS portfolio_sector_group_members_sector ON portfolio_sector_group_members(portfolio_id, sector_id);

CREATE INDEX IF NOT EXISTS portfolio_sector_changes_stock ON portfolio_sector_changes(portfolio_id, stock_id, id);
