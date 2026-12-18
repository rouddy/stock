CREATE TABLE IF NOT EXISTS integration_run_lease (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    holder VARCHAR(32) NOT NULL,
    expires_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

INSERT IGNORE INTO integration_run_lease (id, holder, expires_at) VALUES (1, '', 0);
