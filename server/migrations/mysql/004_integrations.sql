CREATE TABLE IF NOT EXISTS integration_schedule (
    portfolio_id BIGINT PRIMARY KEY,
    interval_hours INTEGER NOT NULL,
    fx_provider VARCHAR(24),
    quote_provider VARCHAR(24),
    active_since BIGINT NOT NULL,
    last_slot BIGINT NOT NULL DEFAULT 0,
    last_run TEXT,
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS integration_connections (
    portfolio_id BIGINT NOT NULL,
    provider VARCHAR(24) NOT NULL,
    sealed BLOB NOT NULL,
    sync_holdings BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (portfolio_id, provider),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS stock_quotes (
    portfolio_id BIGINT NOT NULL,
    stock_id BIGINT NOT NULL,
    currency VARCHAR(3) NOT NULL,
    price DOUBLE NOT NULL,
    source VARCHAR(24) NOT NULL,
    updated_at VARCHAR(24) NOT NULL,
    PRIMARY KEY (portfolio_id, stock_id, currency),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
