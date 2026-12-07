-- MySQL 8.0.16+. DDL commits implicitly, so each statement must support retry.
CREATE TABLE IF NOT EXISTS settings (
    id INT PRIMARY KEY CHECK (id = 1),
    title VARCHAR(255) NOT NULL DEFAULT '가족 포트폴리오',
    base_currency VARCHAR(32) NOT NULL DEFAULT 'KRW',
    valuation_date VARCHAR(32), strategy_revised_at VARCHAR(32),
    single_holding_max_weight DOUBLE NOT NULL DEFAULT 30,
    holding_buy_stop_pp DOUBLE NOT NULL DEFAULT 3,
    holding_rebalance_pp DOUBLE NOT NULL DEFAULT 5,
    rebalance_band_pp DOUBLE NOT NULL DEFAULT 5,
    notes TEXT NOT NULL DEFAULT (''),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP())
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS fx_rates (
    currency VARCHAR(32) PRIMARY KEY,
    rate DOUBLE NOT NULL CHECK (rate > 0),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP())
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS asset_classes (
    code VARCHAR(255) PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    target_weight DOUBLE NOT NULL DEFAULT 0,
    tolerance_pp DOUBLE,
    sort_order BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS sectors (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT (''),
    target_weight DOUBLE NOT NULL DEFAULT 0,
    max_weight DOUBLE, tolerance_pp DOUBLE,
    sort_order BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS sector_groups (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT (''),
    target_weight DOUBLE, max_weight DOUBLE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS sector_group_members (
    group_id BIGINT NOT NULL, sector_id BIGINT NOT NULL,
    PRIMARY KEY (group_id, sector_id),
    FOREIGN KEY (group_id) REFERENCES sector_groups(id) ON DELETE CASCADE,
    FOREIGN KEY (sector_id) REFERENCES sectors(id) ON DELETE CASCADE
) ENGINE=InnoDB;

CREATE TABLE IF NOT EXISTS accounts (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    company VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    account_number VARCHAR(255) NOT NULL,
    account_type VARCHAR(32) NOT NULL CHECK (account_type IN ('general','isa','pension_savings','cma','gold')),
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    UNIQUE (company, account_number)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS stocks (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    name VARCHAR(255) NOT NULL,
    symbol VARCHAR(255) COLLATE utf8mb4_0900_as_ci UNIQUE,
    name_without_symbol VARCHAR(255) COLLATE utf8mb4_0900_as_ci
        GENERATED ALWAYS AS (IF(symbol IS NULL, name, NULL)) STORED UNIQUE,
    asset_class VARCHAR(255) NOT NULL, sector_id BIGINT,
    target_weight DOUBLE, exposures TEXT NOT NULL DEFAULT ('[]'),
    strategy_tags TEXT NOT NULL DEFAULT ('[]'), note TEXT,
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    FOREIGN KEY (asset_class) REFERENCES asset_classes(code) ON UPDATE CASCADE,
    FOREIGN KEY (sector_id) REFERENCES sectors(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS holdings (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    stock_id BIGINT NOT NULL, owner VARCHAR(255) NOT NULL DEFAULT '가족',
    account_id BIGINT, currency VARCHAR(32) NOT NULL,
    quantity DOUBLE, price DOUBLE, market_value DOUBLE NOT NULL,
    cost_basis DOUBLE, purchase_amount DOUBLE, unrealized_gain DOUBLE, return_rate DOUBLE,
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    updated_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    FOREIGN KEY (stock_id) REFERENCES stocks(id),
    FOREIGN KEY (account_id) REFERENCES accounts(id),
    FOREIGN KEY (currency) REFERENCES fx_rates(currency)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS sector_changes (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    stock_id BIGINT NOT NULL, stock_name VARCHAR(255) NOT NULL,
    from_sector VARCHAR(255), to_sector VARCHAR(255), reason TEXT NOT NULL,
    changed_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    INDEX (stock_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS kb_connection (
    id INT PRIMARY KEY CHECK (id = 1),
    sealed BLOB NOT NULL, verified_at VARCHAR(32) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS users (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    google_sub VARCHAR(255) NOT NULL UNIQUE,
    portfolio_key CHAR(32) NOT NULL UNIQUE DEFAULT (LOWER(HEX(RANDOM_BYTES(16)))),
    email VARCHAR(254) COLLATE utf8mb4_0900_as_ci NOT NULL UNIQUE,
    parent_id BIGINT,
    legacy BOOLEAN NOT NULL DEFAULT FALSE CHECK (legacy IN (0,1)),
    legacy_owner TINYINT GENERATED ALWAYS AS (IF(legacy, 1, NULL)) STORED UNIQUE,
    FOREIGN KEY (parent_id) REFERENCES users(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS sessions (
    token_hash VARCHAR(64) PRIMARY KEY, user_id BIGINT NOT NULL, expires BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS family_invitations (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    parent_id BIGINT NOT NULL, email VARCHAR(254) COLLATE utf8mb4_0900_as_ci NOT NULL, expires BIGINT NOT NULL,
    FOREIGN KEY (parent_id) REFERENCES users(id),
    UNIQUE (parent_id, email), INDEX (email)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS mcp_tokens (
    user_id BIGINT PRIMARY KEY, token_hash VARCHAR(64) NOT NULL UNIQUE,
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
