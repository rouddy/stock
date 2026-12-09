-- Default (CLI/legacy owner): id 0. Personal portfolios use their owner's user ID.
-- Existing row IDs remain local to their portfolio; composite foreign keys preserve that scope.
CREATE TABLE IF NOT EXISTS portfolios (
    id BIGINT PRIMARY KEY,
    user_id BIGINT UNIQUE,
    FOREIGN KEY (user_id) REFERENCES users(id),
    account_seq BIGINT NOT NULL DEFAULT 0,
    stock_seq BIGINT NOT NULL DEFAULT 0,
    holding_seq BIGINT NOT NULL DEFAULT 0,
    sector_seq BIGINT NOT NULL DEFAULT 0,
    sector_group_seq BIGINT NOT NULL DEFAULT 0,
    sector_change_seq BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_settings (
    portfolio_id BIGINT NOT NULL,
    title VARCHAR(255) NOT NULL DEFAULT '가족 포트폴리오',
    base_currency VARCHAR(32) NOT NULL DEFAULT 'KRW',
    valuation_date VARCHAR(32), strategy_revised_at VARCHAR(32),
    single_holding_max_weight DOUBLE NOT NULL DEFAULT 30,
    holding_buy_stop_pp DOUBLE NOT NULL DEFAULT 3,
    holding_rebalance_pp DOUBLE NOT NULL DEFAULT 5,
    rebalance_band_pp DOUBLE NOT NULL DEFAULT 5,
    notes TEXT NOT NULL DEFAULT (''),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    PRIMARY KEY (portfolio_id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_fx_rates (
    portfolio_id BIGINT NOT NULL,
    currency VARCHAR(32) NOT NULL,
    rate DOUBLE NOT NULL CHECK (rate > 0),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    PRIMARY KEY (portfolio_id, currency),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_asset_classes (
    portfolio_id BIGINT NOT NULL,
    code VARCHAR(255) NOT NULL, name VARCHAR(255) NOT NULL,
    target_weight DOUBLE NOT NULL DEFAULT 0, tolerance_pp DOUBLE,
    sort_order BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (portfolio_id, code),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_sectors (
    portfolio_id BIGINT NOT NULL,
    id BIGINT NOT NULL, name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    description TEXT NOT NULL DEFAULT (''),
    target_weight DOUBLE NOT NULL DEFAULT 0,
    max_weight DOUBLE, tolerance_pp DOUBLE,
    sort_order BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, name),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_sector_groups (
    portfolio_id BIGINT NOT NULL,
    id BIGINT NOT NULL, name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    description TEXT NOT NULL DEFAULT (''),
    target_weight DOUBLE, max_weight DOUBLE,
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, name),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_sector_group_members (
    portfolio_id BIGINT NOT NULL,
    group_id BIGINT NOT NULL, sector_id BIGINT NOT NULL,
    PRIMARY KEY (portfolio_id, group_id, sector_id),
    FOREIGN KEY (portfolio_id, group_id) REFERENCES portfolio_sector_groups(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_accounts (
    portfolio_id BIGINT NOT NULL,
    id BIGINT NOT NULL, company VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    account_number VARCHAR(255) NOT NULL,
    account_type VARCHAR(32) NOT NULL CHECK (account_type IN ('general','isa','pension_savings','cma','gold')),
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    PRIMARY KEY (portfolio_id, id),
    UNIQUE (portfolio_id, company, account_number),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_stocks (
    portfolio_id BIGINT NOT NULL,
    id BIGINT NOT NULL, name VARCHAR(255) NOT NULL, symbol VARCHAR(255) COLLATE utf8mb4_0900_as_ci,
    asset_class VARCHAR(255) NOT NULL, sector_id BIGINT,
    target_weight DOUBLE, exposures TEXT NOT NULL DEFAULT ('[]'),
    strategy_tags TEXT NOT NULL DEFAULT ('[]'), note TEXT,
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    PRIMARY KEY (portfolio_id, id),
    FOREIGN KEY (portfolio_id, asset_class) REFERENCES portfolio_asset_classes(portfolio_id, code) ON UPDATE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id),
    name_without_symbol VARCHAR(255) COLLATE utf8mb4_0900_as_ci GENERATED ALWAYS AS (IF(symbol IS NULL, name, NULL)) STORED,
    UNIQUE (portfolio_id, symbol),
    UNIQUE (portfolio_id, name_without_symbol),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_holdings (
    portfolio_id BIGINT NOT NULL,
    id BIGINT NOT NULL, stock_id BIGINT NOT NULL, owner VARCHAR(255) NOT NULL DEFAULT '가족',
    account_id BIGINT, currency VARCHAR(32) NOT NULL,
    quantity DOUBLE, price DOUBLE, market_value DOUBLE NOT NULL,
    cost_basis DOUBLE, purchase_amount DOUBLE, unrealized_gain DOUBLE, return_rate DOUBLE,
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    PRIMARY KEY (portfolio_id, id),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id),
    FOREIGN KEY (portfolio_id, account_id) REFERENCES portfolio_accounts(portfolio_id, id),
    FOREIGN KEY (portfolio_id, currency) REFERENCES portfolio_fx_rates(portfolio_id, currency),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_sector_changes (
    portfolio_id BIGINT NOT NULL,
    id BIGINT NOT NULL, stock_id BIGINT NOT NULL, stock_name VARCHAR(255) NOT NULL,
    from_sector VARCHAR(255), to_sector VARCHAR(255), reason TEXT NOT NULL,
    changed_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    PRIMARY KEY (portfolio_id, id),
    INDEX (portfolio_id, stock_id, id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS portfolio_kb_connection (
    portfolio_id BIGINT NOT NULL,
    sealed BLOB NOT NULL, verified_at VARCHAR(32) NOT NULL,
    PRIMARY KEY (portfolio_id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
