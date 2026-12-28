CREATE TABLE IF NOT EXISTS portfolio_stock_events (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    portfolio_id BIGINT NOT NULL,
    stock_id BIGINT NOT NULL,
    name VARCHAR(255) NOT NULL,
    action VARCHAR(32) NOT NULL,
    detail TEXT NOT NULL,
    changed_at VARCHAR(40) NOT NULL,
    INDEX portfolio_events (portfolio_id,id),
    FOREIGN KEY (portfolio_id) REFERENCES portfolios(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
