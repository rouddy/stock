-- 본인이 명시적으로 공유한 한 시점의 전략만 보관한다.
CREATE TABLE family_strategy_templates (
    user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    revision TEXT NOT NULL UNIQUE,
    shared_at TEXT NOT NULL,
    strategy_json TEXT NOT NULL
);
