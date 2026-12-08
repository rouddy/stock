CREATE TABLE IF NOT EXISTS mcp_oauth_clients (
    id VARCHAR(64) PRIMARY KEY,
    redirect_uris TEXT NOT NULL,
    refresh_enabled BOOLEAN NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS mcp_oauth_requests (
    request_hash VARCHAR(64) PRIMARY KEY,
    client_id VARCHAR(64) NOT NULL,
    redirect_uri TEXT NOT NULL,
    state TEXT,
    challenge VARCHAR(64) NOT NULL,
    resource TEXT NOT NULL,
    expires BIGINT NOT NULL,
    code_hash VARCHAR(64) UNIQUE,
    user_id BIGINT,
    used BOOLEAN NOT NULL DEFAULT FALSE,
    INDEX (expires),
    FOREIGN KEY (client_id) REFERENCES mcp_oauth_clients(id),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS mcp_oauth_tokens (
    refresh_hash VARCHAR(64) PRIMARY KEY,
    access_hash VARCHAR(64) NOT NULL UNIQUE,
    grant_id VARCHAR(64) NOT NULL,
    client_id VARCHAR(64) NOT NULL,
    user_id BIGINT NOT NULL,
    resource TEXT NOT NULL,
    access_expires BIGINT NOT NULL,
    refresh_expires BIGINT NOT NULL,
    used BOOLEAN NOT NULL DEFAULT FALSE,
    INDEX (grant_id), INDEX (refresh_expires),
    FOREIGN KEY (client_id) REFERENCES mcp_oauth_clients(id),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
