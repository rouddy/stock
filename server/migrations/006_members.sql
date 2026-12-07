-- 사용자의 Google 식별자와 개인 원장을 일대일로 연결한다.
CREATE TABLE users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    google_sub TEXT NOT NULL UNIQUE,
    portfolio_key TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    parent_id INTEGER REFERENCES users(id),
    legacy INTEGER NOT NULL DEFAULT 0 CHECK (legacy IN (0,1)),
    CHECK (parent_id IS NULL OR parent_id <> id)
);
CREATE UNIQUE INDEX one_legacy_portfolio ON users(legacy) WHERE legacy = 1;
CREATE INDEX family_members ON users(parent_id);

CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires INTEGER NOT NULL
);
CREATE TABLE family_invitations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id INTEGER NOT NULL REFERENCES users(id),
    email TEXT NOT NULL COLLATE NOCASE,
    expires INTEGER NOT NULL,
    UNIQUE(parent_id, email)
);
CREATE INDEX invitation_recipient ON family_invitations(email);
