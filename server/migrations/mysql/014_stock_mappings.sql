CREATE TABLE IF NOT EXISTS portfolio_stock_mappings (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    portfolio_id BIGINT NOT NULL,
    account_id BIGINT NOT NULL,
    stock_id BIGINT NOT NULL,
    currency VARCHAR(32) NOT NULL,
    raw_name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    raw_symbol VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL DEFAULT '',
    market VARCHAR(255),
    source VARCHAR(32) NOT NULL,
    status VARCHAR(32) NOT NULL CHECK (status IN ('observed','confirmed','blocked','conflict')),
    evidence VARCHAR(32) NOT NULL,
    confirmed_at VARCHAR(32),
    last_seen_at VARCHAR(32) NOT NULL,
    UNIQUE KEY portfolio_mapping (portfolio_id, account_id, currency, raw_name, raw_symbol, stock_id),
    INDEX portfolio_mappings_stock (portfolio_id,stock_id),
    FOREIGN KEY (portfolio_id, account_id) REFERENCES portfolio_accounts(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
