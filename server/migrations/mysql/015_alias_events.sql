CREATE TABLE IF NOT EXISTS stock_alias_events (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    broker VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    alias_name VARCHAR(255) COLLATE utf8mb4_0900_as_ci NOT NULL,
    stock_master_id BIGINT NOT NULL,
    symbol VARCHAR(255) NOT NULL,
    action VARCHAR(16) NOT NULL CHECK (action IN ('share','stop')),
    source VARCHAR(24) NOT NULL,
    changed_at VARCHAR(40) NOT NULL,
    INDEX stock_alias_event_key (broker,alias_name,stock_master_id,id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
