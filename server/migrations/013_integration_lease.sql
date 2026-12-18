CREATE TABLE IF NOT EXISTS integration_run_lease (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    holder VARCHAR(32) NOT NULL,
    expires_at BIGINT NOT NULL
);

INSERT OR IGNORE INTO integration_run_lease (id, holder, expires_at) VALUES (1, '', 0);
