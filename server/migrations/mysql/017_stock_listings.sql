CREATE TABLE IF NOT EXISTS stock_listings (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    stock_master_id BIGINT,
    active_master_id BIGINT UNIQUE,
    name VARCHAR(255) NOT NULL,
    symbol VARCHAR(255) NOT NULL,
    code_key VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    exchange VARCHAR(255),
    source VARCHAR(24) NOT NULL,
    verified BOOLEAN NOT NULL,
    valid_from VARCHAR(40),
    valid_to VARCHAR(40),
    INDEX listing_code (code_key,valid_to),
    INDEX listing_master (stock_master_id,id),
    FOREIGN KEY (stock_master_id) REFERENCES stock_master(id) ON DELETE SET NULL,
    CHECK ((valid_to IS NULL AND active_master_id IS NOT NULL) OR (valid_to IS NOT NULL AND active_master_id IS NULL))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
