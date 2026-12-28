-- 공유 중지 이력은 활성 별칭을 삭제한 뒤에도 남긴다. 판단 범위는 증권사·별칭·종목 단위다.
CREATE TABLE stock_alias_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    broker TEXT NOT NULL COLLATE NOCASE,
    alias_name TEXT NOT NULL COLLATE NOCASE,
    stock_master_id INTEGER NOT NULL,
    symbol TEXT NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('share','stop')),
    source TEXT NOT NULL,
    changed_at TEXT NOT NULL
);
CREATE INDEX stock_alias_event_key ON stock_alias_events(broker,alias_name,stock_master_id,id);
CREATE INDEX mapping_name ON portfolio_stock_mappings(raw_name);
