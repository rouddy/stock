CREATE TABLE IF NOT EXISTS mcp_oauth_clients (
    id TEXT PRIMARY KEY NOT NULL,
    redirect_uris TEXT NOT NULL,
    refresh_enabled BOOLEAN NOT NULL
);

CREATE TABLE IF NOT EXISTS mcp_oauth_requests (
    request_hash TEXT PRIMARY KEY NOT NULL,
    client_id TEXT NOT NULL REFERENCES mcp_oauth_clients(id),
    redirect_uri TEXT NOT NULL,
    state TEXT,
    challenge TEXT NOT NULL,
    resource TEXT NOT NULL,
    expires INTEGER NOT NULL,
    code_hash TEXT UNIQUE,
    user_id INTEGER REFERENCES users(id) ON DELETE CASCADE,
    used BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX IF NOT EXISTS mcp_oauth_requests_expiry ON mcp_oauth_requests(expires);

CREATE TABLE IF NOT EXISTS mcp_oauth_tokens (
    refresh_hash TEXT PRIMARY KEY NOT NULL,
    access_hash TEXT NOT NULL UNIQUE,
    grant_id TEXT NOT NULL,
    client_id TEXT NOT NULL REFERENCES mcp_oauth_clients(id),
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    resource TEXT NOT NULL,
    access_expires INTEGER NOT NULL,
    refresh_expires INTEGER NOT NULL,
    used BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX IF NOT EXISTS mcp_oauth_tokens_grant ON mcp_oauth_tokens(grant_id);
CREATE INDEX IF NOT EXISTS mcp_oauth_tokens_expiry ON mcp_oauth_tokens(refresh_expires);
