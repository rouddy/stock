-- 종목을 분리하거나 잔고를 교체해도 원장 안의 정정 이력은 유지한다.
CREATE TABLE portfolio_stock_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    portfolio_id INTEGER NOT NULL REFERENCES portfolios(id) ON DELETE CASCADE,
    stock_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    action TEXT NOT NULL,
    detail TEXT NOT NULL,
    changed_at TEXT NOT NULL
);
CREATE INDEX portfolio_events ON portfolio_stock_events(portfolio_id,id);
