-- Authentication schema for new installations. Older databases already contain these tables.
CREATE TABLE IF NOT EXISTS users (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    google_sub VARCHAR(255) NOT NULL UNIQUE,
    portfolio_key CHAR(32) NOT NULL UNIQUE DEFAULT (LOWER(HEX(RANDOM_BYTES(16)))),
    email VARCHAR(254) COLLATE utf8mb4_0900_as_ci NOT NULL UNIQUE,
    parent_id BIGINT,
    legacy BOOLEAN NOT NULL DEFAULT FALSE CHECK (legacy IN (0,1)),
    legacy_owner TINYINT GENERATED ALWAYS AS (IF(legacy, 1, NULL)) STORED UNIQUE,
    FOREIGN KEY (parent_id) REFERENCES users(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS sessions (
    token_hash VARCHAR(64) PRIMARY KEY, user_id BIGINT NOT NULL, expires BIGINT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS family_invitations (
    id BIGINT PRIMARY KEY AUTO_INCREMENT,
    parent_id BIGINT NOT NULL, email VARCHAR(254) COLLATE utf8mb4_0900_as_ci NOT NULL, expires BIGINT NOT NULL,
    FOREIGN KEY (parent_id) REFERENCES users(id),
    UNIQUE (parent_id, email), INDEX (email)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;

CREATE TABLE IF NOT EXISTS mcp_tokens (
    user_id BIGINT PRIMARY KEY, token_hash VARCHAR(64) NOT NULL UNIQUE,
    created_at VARCHAR(32) NOT NULL DEFAULT (UTC_TIMESTAMP()),
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
