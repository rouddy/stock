CREATE TABLE IF NOT EXISTS portfolio_family_stock_links (
    portfolio_id BIGINT NOT NULL,
    stock_id BIGINT NOT NULL,
    member_stock_id BIGINT NOT NULL CHECK (member_stock_id < 0),
    PRIMARY KEY (portfolio_id,stock_id),
    UNIQUE KEY family_source (portfolio_id,member_stock_id),
    FOREIGN KEY (portfolio_id,stock_id) REFERENCES portfolio_stocks(portfolio_id,id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
