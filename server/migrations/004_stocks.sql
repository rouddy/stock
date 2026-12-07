-- 종목 마스터(stocks)와 계좌별 보유 잔고 원장(holdings) 분리.
--
-- - stocks: 모니터링·분류·목표 비중·태그·메모 (1종목 1행, 미보유 종목도 등록 가능)
-- - holdings: 증권 계좌별 실제 보유 잔고 팩트 (stock_id NOT NULL → 보유 종목은 반드시 stocks에 존재)
--   ON DELETE RESTRICT로 보유 잔고가 남아 있는 종목은 삭제할 수 없다.
-- - sector_changes: 주 섹터는 stocks 속성이므로 stock_id / stock_name 기준으로 전환한다.

CREATE TABLE stocks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL,
    symbol        TEXT,                                   -- 대문자 티커 (NULL 가능, 대소문자 무시 UNIQUE)
    asset_class   TEXT    NOT NULL REFERENCES asset_classes(code) ON UPDATE CASCADE,
    sector_id     INTEGER REFERENCES sectors(id),         -- equity만 사용
    target_weight REAL,                                   -- Level 3: 가족 전체 대비 종목 목표(%)
    exposures     TEXT    NOT NULL DEFAULT '[]',          -- 보조 노출 태그 (JSON 배열)
    strategy_tags TEXT    NOT NULL DEFAULT '[]',          -- 전략 태그 (JSON 배열)
    note          TEXT,
    created_at    TEXT    NOT NULL DEFAULT (datetime('now')),
    updated_at    TEXT    NOT NULL DEFAULT (datetime('now'))
);

CREATE UNIQUE INDEX idx_stocks_symbol ON stocks(symbol COLLATE NOCASE) WHERE symbol IS NOT NULL;
CREATE UNIQUE INDEX idx_stocks_name_nosym ON stocks(name COLLATE NOCASE) WHERE symbol IS NULL;
CREATE INDEX idx_stocks_sector ON stocks(sector_id);
CREATE INDEX idx_stocks_asset_class ON stocks(asset_class);

-- 기존 holdings에서 종목별 대표 행을 추출해 stocks로 이관한다.
-- 같은 종목(티커 우선, 없으면 대소문자 무시 종목명)이 여러 계좌에 있으면
-- market_value가 가장 큰 행(동률 시 id 오름차순)을 대표로 하고 target_weight는 합산한다.
WITH keyed AS (
    SELECT
        id,
        trim(name) AS name,
        CASE WHEN symbol IS NOT NULL AND trim(symbol) != '' THEN upper(trim(symbol)) ELSE NULL END AS symbol,
        CASE
            WHEN symbol IS NOT NULL AND trim(symbol) != '' THEN 'symbol:' || upper(trim(symbol))
            ELSE 'name:' || lower(trim(name))
        END AS stock_key,
        asset_class,
        sector_id,
        market_value,
        target_weight,
        exposures,
        strategy_tags,
        note,
        created_at,
        updated_at
    FROM holdings
),
ranked AS (
    SELECT
        *,
        ROW_NUMBER() OVER (PARTITION BY stock_key ORDER BY market_value DESC, id ASC) AS rn,
        SUM(target_weight) OVER (PARTITION BY stock_key) AS sum_target_weight,
        MIN(created_at) OVER (PARTITION BY stock_key) AS min_created_at,
        MAX(updated_at) OVER (PARTITION BY stock_key) AS max_updated_at
    FROM keyed
)
INSERT INTO stocks (name, symbol, asset_class, sector_id, target_weight, exposures, strategy_tags, note, created_at, updated_at)
SELECT
    r.name,
    r.symbol,
    r.asset_class,
    CASE
        WHEN r.asset_class = 'equity' THEN COALESCE(
            r.sector_id,
            (SELECT k2.sector_id FROM keyed k2 WHERE k2.stock_key = r.stock_key AND k2.asset_class = 'equity' AND k2.sector_id IS NOT NULL ORDER BY k2.market_value DESC, k2.id ASC LIMIT 1)
        )
        ELSE NULL
    END,
    r.sum_target_weight,
    CASE
        WHEN r.exposures != '[]' THEN r.exposures
        ELSE COALESCE(
            (SELECT k2.exposures FROM keyed k2 WHERE k2.stock_key = r.stock_key AND k2.exposures != '[]' ORDER BY k2.market_value DESC, k2.id ASC LIMIT 1),
            '[]'
        )
    END,
    CASE
        WHEN r.strategy_tags != '[]' THEN r.strategy_tags
        ELSE COALESCE(
            (SELECT k2.strategy_tags FROM keyed k2 WHERE k2.stock_key = r.stock_key AND k2.strategy_tags != '[]' ORDER BY k2.market_value DESC, k2.id ASC LIMIT 1),
            '[]'
        )
    END,
    COALESCE(
        r.note,
        (SELECT k2.note FROM keyed k2 WHERE k2.stock_key = r.stock_key AND k2.note IS NOT NULL AND trim(k2.note) != '' ORDER BY k2.market_value DESC, k2.id ASC LIMIT 1)
    ),
    r.min_created_at,
    r.max_updated_at
FROM ranked r
WHERE r.rn = 1
ORDER BY r.id ASC;

-- 새 holdings 테이블 (계좌별 보유 잔고 팩트만 보관)
CREATE TABLE holdings_new (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    stock_id        INTEGER NOT NULL REFERENCES stocks(id) ON DELETE RESTRICT,
    owner           TEXT    NOT NULL DEFAULT '가족',
    account_id      INTEGER REFERENCES accounts(id),
    currency        TEXT    NOT NULL REFERENCES fx_rates(currency),
    quantity        REAL,
    price           REAL,
    market_value    REAL    NOT NULL,
    cost_basis      REAL,
    purchase_amount REAL,
    unrealized_gain REAL,
    return_rate     REAL,
    created_at      TEXT    NOT NULL DEFAULT (datetime('now')),
    updated_at      TEXT    NOT NULL DEFAULT (datetime('now'))
);

INSERT INTO holdings_new (
    id, stock_id, owner, account_id, currency,
    quantity, price, market_value,
    cost_basis, purchase_amount, unrealized_gain, return_rate,
    created_at, updated_at
)
SELECT
    h.id,
    s.id,
    h.owner,
    h.account_id,
    h.currency,
    h.quantity,
    h.price,
    h.market_value,
    h.cost_basis,
    h.purchase_amount,
    h.unrealized_gain,
    h.return_rate,
    h.created_at,
    h.updated_at
FROM holdings h
JOIN stocks s ON (
    (h.symbol IS NOT NULL AND trim(h.symbol) != '' AND s.symbol = upper(trim(h.symbol)))
    OR ((h.symbol IS NULL OR trim(h.symbol) = '') AND s.symbol IS NULL AND lower(trim(s.name)) = lower(trim(h.name)))
);

-- 주 섹터 변경 이력을 stock_id / stock_name 기준으로 이관 (FK 없음 — 종목 삭제 후에도 이력 보존)
CREATE TABLE sector_changes_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    stock_id    INTEGER NOT NULL,
    stock_name  TEXT    NOT NULL,
    from_sector TEXT,
    to_sector   TEXT,
    reason      TEXT    NOT NULL,
    changed_at  TEXT    NOT NULL DEFAULT (datetime('now'))
);

INSERT INTO sector_changes_new (id, stock_id, stock_name, from_sector, to_sector, reason, changed_at)
SELECT
    sc.id,
    COALESCE(hn.stock_id, sc.holding_id),
    sc.holding_name,
    sc.from_sector,
    sc.to_sector,
    sc.reason,
    sc.changed_at
FROM sector_changes sc
LEFT JOIN holdings_new hn ON hn.id = sc.holding_id;

DROP TABLE sector_changes;
ALTER TABLE sector_changes_new RENAME TO sector_changes;
CREATE INDEX idx_sector_changes_stock ON sector_changes(stock_id);

DROP TABLE holdings;
ALTER TABLE holdings_new RENAME TO holdings;
CREATE INDEX idx_holdings_stock ON holdings(stock_id);
CREATE INDEX idx_holdings_account ON holdings(account_id);
