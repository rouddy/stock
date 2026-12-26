CREATE TABLE IF NOT EXISTS family_strategy_templates (
    user_id BIGINT PRIMARY KEY,
    revision VARCHAR(64) NOT NULL UNIQUE,
    shared_at VARCHAR(32) NOT NULL,
    strategy_json MEDIUMTEXT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
