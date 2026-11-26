-- 포트폴리오 전역 설정 (단일 행)
CREATE TABLE settings (
    id                        INTEGER PRIMARY KEY CHECK (id = 1),
    title                     TEXT    NOT NULL DEFAULT '가족 포트폴리오',
    base_currency             TEXT    NOT NULL DEFAULT 'KRW',
    valuation_date            TEXT,              -- 평가 기준일 (YYYY-MM-DD)
    strategy_revised_at       TEXT,              -- 자산배분 전략 개정일 (YYYY-MM-DD)
    single_holding_max_weight REAL    NOT NULL DEFAULT 30,  -- 단일 종목 가족 전체 비중 상한(%)
    holding_buy_stop_pp       REAL    NOT NULL DEFAULT 3,   -- 종목 목표 초과 시 신규 매수 중단 검토(%p)
    holding_rebalance_pp      REAL    NOT NULL DEFAULT 5,   -- 종목 목표 초과 시 리밸런싱 검토(%p)
    rebalance_band_pp         REAL    NOT NULL DEFAULT 5,   -- 자산군/섹터 기본 허용 범위(%p)
    notes                     TEXT    NOT NULL DEFAULT '',  -- 전략 원칙·점검 규칙 (markdown)
    updated_at                TEXT    NOT NULL DEFAULT (datetime('now'))
);
INSERT INTO settings (id) VALUES (1);

-- 통화별 환율: 1 단위당 KRW
CREATE TABLE fx_rates (
    currency   TEXT PRIMARY KEY,
    rate       REAL NOT NULL CHECK (rate > 0),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
INSERT INTO fx_rates (currency, rate) VALUES ('KRW', 1);

-- Level 1: 자산군. 'equity'(주식 위험자산)만 주 섹터를 가진다.
CREATE TABLE asset_classes (
    code          TEXT    PRIMARY KEY,
    name          TEXT    NOT NULL,
    target_weight REAL    NOT NULL DEFAULT 0,  -- 가족 전체 대비 목표(%)
    tolerance_pp  REAL,                        -- NULL이면 settings.rebalance_band_pp
    sort_order    INTEGER NOT NULL DEFAULT 0
);
INSERT INTO asset_classes (code, name, sort_order) VALUES
    ('equity', '주식 위험자산', 1),
    ('cash',   '현금',          2),
    ('gold',   '금',            3),
    ('bond',   '채권',          4);

-- Level 2: 주 섹터 (주식 위험자산 내부 비중)
CREATE TABLE sectors (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    description   TEXT    NOT NULL DEFAULT '',
    target_weight REAL    NOT NULL DEFAULT 0,  -- 위험자산 내 목표(%)
    max_weight    REAL,                        -- 위험자산 내 점검 상한(%)
    tolerance_pp  REAL,
    sort_order    INTEGER NOT NULL DEFAULT 0
);

-- 여러 섹터의 합산 비중 점검 (예: AI 합산, 에너지·전력·원자력 합산)
CREATE TABLE sector_groups (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description   TEXT NOT NULL DEFAULT '',
    target_weight REAL,  -- 위험자산 내 합산 목표(%)
    max_weight    REAL   -- 위험자산 내 합산 점검 상한(%)
);
CREATE TABLE sector_group_members (
    group_id  INTEGER NOT NULL REFERENCES sector_groups(id) ON DELETE CASCADE,
    sector_id INTEGER NOT NULL REFERENCES sectors(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, sector_id)
);

-- 보유 종목. market_value는 보유 통화 기준 평가액이며 KRW 환산은 fx_rates로 계산한다.
CREATE TABLE holdings (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT NOT NULL,
    symbol        TEXT,
    owner         TEXT NOT NULL DEFAULT '가족',
    asset_class   TEXT NOT NULL REFERENCES asset_classes(code) ON UPDATE CASCADE,
    sector_id     INTEGER REFERENCES sectors(id),
    currency      TEXT NOT NULL REFERENCES fx_rates(currency),
    quantity      REAL,
    price         REAL,
    market_value  REAL NOT NULL,
    target_weight REAL,               -- Level 3: 가족 전체 대비 종목 목표(%)
    exposures     TEXT NOT NULL DEFAULT '[]',  -- 보조 노출 태그 (JSON 배열)
    strategy_tags TEXT NOT NULL DEFAULT '[]',  -- 전략 태그 (JSON 배열)
    note          TEXT,
    created_at    TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at    TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_holdings_sector ON holdings(sector_id);
CREATE INDEX idx_holdings_symbol ON holdings(symbol);

-- 주 섹터 변경 이력 (종목 삭제 후에도 보존하기 위해 FK를 두지 않는다)
CREATE TABLE sector_changes (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    holding_id   INTEGER NOT NULL,
    holding_name TEXT    NOT NULL,
    from_sector  TEXT,
    to_sector    TEXT,
    reason       TEXT    NOT NULL,
    changed_at   TEXT    NOT NULL DEFAULT (datetime('now'))
);
