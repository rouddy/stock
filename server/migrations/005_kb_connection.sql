-- App Key와 Secret은 함께 인증 암호화하고, 복호화 키는 DB 밖에 보관한다.
CREATE TABLE kb_connection (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    sealed BLOB NOT NULL,
    verified_at TEXT NOT NULL
);
