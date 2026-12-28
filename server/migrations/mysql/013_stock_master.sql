CREATE TABLE IF NOT EXISTS stock_master (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    symbol VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL UNIQUE CHECK (CHAR_LENGTH(TRIM(symbol)) > 0),
    exchange VARCHAR(255)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS stock_aliases (
    broker VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    alias_name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    stock_master_id BIGINT NOT NULL,
    PRIMARY KEY (broker, alias_name, stock_master_id),
    FOREIGN KEY (stock_master_id) REFERENCES stock_master(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

ALTER TABLE portfolio_stocks
    ADD COLUMN stock_master_id BIGINT,
    ADD UNIQUE KEY portfolio_master (portfolio_id, stock_master_id),
    ADD CONSTRAINT portfolio_master_fk FOREIGN KEY (stock_master_id) REFERENCES stock_master(id);

CREATE TABLE IF NOT EXISTS portfolio_stock_sources (
    portfolio_id BIGINT NOT NULL,
    stock_id BIGINT NOT NULL,
    original_name VARCHAR(255),
    original_symbol VARCHAR(255),
    display_name VARCHAR(255),
    alias_master_id BIGINT,
    auto_match BOOLEAN NOT NULL DEFAULT TRUE,
    CHECK (original_name IS NOT NULL OR original_symbol IS NOT NULL OR display_name IS NOT NULL),
    PRIMARY KEY (portfolio_id, stock_id),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, alias_master_id) REFERENCES portfolio_stocks(portfolio_id, stock_master_id) ON UPDATE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
