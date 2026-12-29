//! 상장 종목과 확인된 증권사 별칭은 원장 간 공유한다.
//! 종목을 보유하거나 분류한 사실과 미확인 원본명은 원장에만 저장한다.
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseTransaction, DbBackend, FromQueryResult, Set, Statement, Value,
};

use crate::{
    entity::stock,
    portfolio_db::{LocalId, PortfolioDb},
    research::canonical_symbol,
};

pub(super) fn sql<const N: usize>(conn: &impl ConnectionTrait, query: &str, args: [Value; N]) -> Statement {
    Statement::from_sql_and_values(conn.get_database_backend(), query, args)
}

// 같은 원장의 대표 종목 ID를 조회 시 복원한다. 다른 원장에 있는 전략 정보는 읽지 않는다.
#[derive(FromQueryResult)]
pub struct Identity {
    pub id: i64,
    pub name: String,
    pub symbol: Option<String>,
    original_symbol: Option<String>,
    pub display_name: Option<String>,
    pub parent_id: Option<i64>,
    pub asset_class: String,
}

/// 원장의 과거 접미사를 유지하되 마스터의 티커 자체가 바뀌면 새 코드를 따른다.
pub fn local_symbol(symbol: String, original: Option<String>) -> String {
    original
        .filter(|value| canonical_symbol(value) == canonical_symbol(&symbol))
        .unwrap_or(symbol)
}

impl Identity {
    fn with_original_symbol(mut self) -> Self {
        self.symbol = self
            .symbol
            .map(|symbol| local_symbol(symbol, self.original_symbol.take()));
        self
    }
}

const IDENTITY_COLUMNS: &str = "COALESCE(src.original_name, m.name) AS name, m.symbol, src.original_symbol,
    src.display_name, representative.id AS parent_id";
const STOCKS: &str = "FROM portfolio_stocks s
    LEFT JOIN stock_master m ON m.id=s.stock_master_id
    LEFT JOIN portfolio_stock_sources src ON src.portfolio_id=s.portfolio_id AND src.stock_id=s.id
    LEFT JOIN portfolio_stocks representative ON representative.portfolio_id=s.portfolio_id
        AND representative.stock_master_id=src.alias_master_id
    WHERE s.portfolio_id=?";

pub async fn identities(conn: &impl ConnectionTrait, portfolio: i64) -> Result<Vec<Identity>> {
    let query = format!("SELECT s.id, s.asset_class, {IDENTITY_COLUMNS} {STOCKS} ORDER BY s.id");
    Ok(Identity::find_by_statement(sql(conn, &query, [portfolio.into()]))
        .all(conn)
        .await?
        .into_iter()
        .map(Identity::with_original_symbol)
        .collect())
}

pub async fn rows<C: ConnectionTrait>(db: &PortfolioDb<C>, id: Option<i64>) -> Result<Vec<(stock::Model, Identity)>> {
    let query = format!("SELECT s.*, {IDENTITY_COLUMNS} {STOCKS}");
    let stmt = match id {
        Some(id) => sql(&db.conn, &format!("{query} AND s.id=?"), [db.id.into(), id.into()]),
        None => db.statement(&format!("{query} ORDER BY s.id")),
    };
    db.conn
        .query_all_raw(stmt)
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                stock::Model::from_query_result(&row, "")?,
                Identity::from_query_result(&row, "")?.with_original_symbol(),
            ))
        })
        .collect()
}

#[derive(FromQueryResult)]
pub(super) struct Master {
    pub id: i64,
    pub name: String,
    pub symbol: String,
}

pub(super) fn exchange_hint(symbol: &str) -> Option<&'static str> {
    match symbol.rsplit_once('.')?.1 {
        "KS" => Some("KOSPI"),
        "KQ" => Some("KOSDAQ"),
        "O" | "NAS" | "NASDAQ" => Some("NASDAQ"),
        "K" | "NYS" | "NYSE" => Some("NYSE"),
        "AMX" | "AMEX" => Some("AMEX"),
        "T" | "TSE" => Some("TSE"),
        "HK" | "HKS" => Some("HKEX"),
        "SS" | "SHS" => Some("SSE"),
        "SZ" | "SZS" => Some("SZSE"),
        _ => None,
    }
}

/// 새 원장에서 같은 종목을 등록해도 기존 표준명과 다른 원장의 설정을 덮어쓰지 않는다.
pub(super) async fn raw_master(
    conn: &DatabaseTransaction,
    name: &str,
    symbol: &str,
    exchange: Option<&str>,
) -> Result<Master> {
    ensure!(
        !symbol.is_empty() && !name.trim().is_empty(),
        "종목명과 티커가 필요합니다"
    );
    let insert = match conn.get_database_backend() {
        DbBackend::MySql => {
            "INSERT INTO stock_master(name,symbol,exchange) VALUES(?,?,?)
            ON DUPLICATE KEY UPDATE id=id"
        }
        _ => {
            "INSERT INTO stock_master(name,symbol,exchange) VALUES(?,?,?)
            ON CONFLICT(symbol) DO NOTHING"
        }
    };
    conn.execute_raw(sql(
        conn,
        insert,
        [name.into(), symbol.into(), exchange.into()],
    ))
    .await?;
    let select = "SELECT id, name, symbol FROM stock_master WHERE symbol=?";
    Master::find_by_statement(sql(conn, select, [symbol.into()]))
        .one(conn)
        .await?
        .context("공통 종목을 찾을 수 없습니다")
}

/// 원장에 별도로 보존할 이름·코드·연결이 있는 경우에만 원본 행을 둔다.
pub(super) async fn save_source(
    conn: &DatabaseTransaction,
    portfolio_id: i64,
    id: i64,
    name: Option<&str>,
    symbol: Option<&str>,
    display: Option<&str>,
    alias_master_id: Option<i64>,
) -> Result<()> {
    let insert = "INSERT INTO portfolio_stock_sources
        (portfolio_id,stock_id,original_name,original_symbol,display_name,alias_master_id)
        VALUES (?,?,?,?,?,?)";
    let update = match conn.get_database_backend() {
        DbBackend::MySql => "ON DUPLICATE KEY UPDATE original_name=VALUES(original_name),
            original_symbol=VALUES(original_symbol),display_name=VALUES(display_name),alias_master_id=VALUES(alias_master_id)",
        _ => "ON CONFLICT(portfolio_id,stock_id) DO UPDATE SET original_name=excluded.original_name,
            original_symbol=excluded.original_symbol,display_name=excluded.display_name,alias_master_id=excluded.alias_master_id",
    };
    conn.execute_raw(sql(
        conn,
        &format!("{insert} {update}"),
        [
            portfolio_id.into(),
            id.into(),
            name.into(),
            symbol.into(),
            display.into(),
            alias_master_id.into(),
        ],
    ))
    .await?;
    Ok(())
}

// 같은 원장에 이미 005930, 005930.KS가 각각 있는 경우에는 이름을 바꿔도 해당 참조를 보존한다.
async fn listing_for_save(
    db: &PortfolioDb<DatabaseTransaction>,
    id: Option<i64>,
    symbol: &str,
) -> Result<Master> {
    let key = canonical_symbol(symbol);
    if let Some(id) = id
        && key != symbol
    {
        let query = "SELECT m.id,m.name,m.symbol FROM stock_master m
            JOIN portfolio_stocks s ON s.stock_master_id=m.id
            WHERE s.portfolio_id=? AND s.id=? AND m.symbol=?";
        if let Some(existing) =
            Master::find_by_statement(sql(&db.conn, query, [db.id.into(), id.into(), symbol.into()]))
                .one(&db.conn)
                .await?
        {
            return Ok(existing);
        }
    }
    crate::stock_listings::register(&db.conn, &key, &key, exchange_hint(symbol), "private").await
}

/// 신규·기존 종목의 개인 설정과 마스터 참조를 같은 쓰기 트랜잭션에서 저장한다.
pub async fn save(
    db: &PortfolioDb<DatabaseTransaction>,
    id: Option<i64>,
    mut row: stock::ActiveModel,
    name: &str,
    symbol: Option<&str>,
    display: Option<&str>,
) -> Result<i64> {
    let stock_id = match id {
        Some(id) => id,
        None => db.next_id(LocalId::Stock).await?,
    };
    let listed = match symbol {
        Some(symbol) => Some(listing_for_save(db, id, symbol).await?),
        None => None,
    };
    row.id = Set(stock_id);
    row.portfolio_id = Set(db.id);
    row.stock_master_id = Set(listed.as_ref().map(|m| m.id));
    if id.is_some() {
        row.update(&db.conn).await?;
    } else {
        row.insert(&db.conn).await?;
    }
    let original_name = listed.as_ref().is_none_or(|m| m.name != name).then_some(name);
    let original_symbol = symbol.filter(|s| listed.as_ref().is_some_and(|m| m.symbol != *s));
    if original_name.is_some() || display.is_some() || original_symbol.is_some() {
        save_source(&db.conn, db.id, stock_id, original_name, original_symbol, display, None).await?;
    } else if id.is_some() {
        db.conn
            .execute_raw(sql(
                &db.conn,
                "DELETE FROM portfolio_stock_sources WHERE portfolio_id=? AND stock_id=?",
                [db.id.into(), stock_id.into()],
            ))
            .await?;
    }
    Ok(stock_id)
}

// v19 이관은 이력 테이블을 만들기 전에도 실행된다.
async fn insert_alias(conn: &DatabaseTransaction, broker: &str, name: &str, master_id: i64) -> Result<()> {
    let insert = match conn.get_database_backend() {
        DbBackend::MySql => {
            "INSERT INTO stock_aliases(broker,alias_name,stock_master_id) VALUES (?,?,?)
            ON DUPLICATE KEY UPDATE stock_master_id=stock_master_id"
        }
        _ => "INSERT INTO stock_aliases(broker,alias_name,stock_master_id) VALUES (?,?,?) ON CONFLICT DO NOTHING",
    };
    conn.execute_raw(sql(
        conn,
        insert,
        [broker.trim().into(), name.trim().into(), master_id.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) async fn alias_event(conn: &DatabaseTransaction, broker: &str, name: &str, master_id: i64, action: &str, source: &str) -> Result<()> {
    conn.execute_raw(sql(conn, "INSERT INTO stock_alias_events(broker,alias_name,stock_master_id,symbol,action,source,changed_at)
        SELECT ?,?,id,symbol,?,?,? FROM stock_master WHERE id=?",
        [broker.into(), name.into(), action.into(), source.into(), crate::ops::now().into(),master_id.into()])).await?;
    Ok(())
}

/// 중지한 연결은 관리자가 직접 복구하기 전까지 외부 API로 재생성하지 않는다.
pub(crate) async fn publish_alias(conn: &DatabaseTransaction, broker: &str, name: &str, master_id: i64, source: &str) -> Result<()> {
    let (broker, name) = (broker.trim(), name.trim());
    let args = || [broker.into(),name.into(),master_id.into()];
    if source != "admin" {
        let last = conn.query_one_raw(sql(conn, "SELECT action FROM stock_alias_events
            WHERE broker=? AND alias_name=? AND stock_master_id=? ORDER BY id DESC LIMIT 1", args())).await?;
        if let Some(last) = last && last.try_get::<String>("","action")? == "stop" {
            return Ok(());
        }
    }
    if conn.query_one_raw(sql(conn,
        "SELECT 1 FROM stock_aliases WHERE broker=? AND alias_name=? AND stock_master_id=?", args())).await?.is_none() {
        insert_alias(conn,broker,name,master_id).await?;
        alias_event(conn,broker,name,master_id,"share",source).await?;
    }
    Ok(())
}

/// 기존 스키마의 연결만 이관한다. 신규 공유는 범위를 명시한 publish_alias를 사용한다.
pub(super) async fn share_source(
    conn: &DatabaseTransaction,
    portfolio: i64,
    id: i64,
    name: &str,
    master_id: i64,
) -> Result<()> {
    let query = "SELECT DISTINCT a.company FROM portfolio_holdings h JOIN portfolio_accounts a
        ON a.portfolio_id=h.portfolio_id AND a.id=h.account_id WHERE h.portfolio_id=? AND h.stock_id=?";
    let brokers = conn
        .query_all_raw(sql(conn, query, [portfolio.into(), id.into()]))
        .await?;
    if brokers.is_empty() {
        insert_alias(conn, "", name, master_id).await?;
    }
    for broker in brokers {
        insert_alias(conn, &broker.try_get::<String>("", "company")?, name, master_id).await?;
    }
    Ok(())
}

/// 증권사 API가 직접 돌려준 종목명과 코드만 해당 증권사의 별칭으로 등록한다.
pub async fn remember_broker_name(
    db: &PortfolioDb<DatabaseTransaction>,
    broker: &str,
    name: &str,
    id: i64,
) -> Result<()> {
    if broker.trim().is_empty() || name.trim().is_empty() {
        return Ok(());
    }
    let query = "SELECT stock_master_id FROM portfolio_stocks
        WHERE portfolio_id=? AND id=? AND stock_master_id IS NOT NULL AND asset_class='equity'";
    if let Some(row) = db
        .conn
        .query_one_raw(sql(&db.conn, query, [db.id.into(), id.into()]))
        .await?
    {
        publish_alias(&db.conn, broker, name, row.try_get_by_index(0)?, "broker").await?;
    }
    Ok(())
}

/// 원장 내부의 연결만 변경한다. 원본명을 공유할지는 호출자가 권한을 확인한 뒤 결정한다.
pub async fn link(db: &PortfolioDb<DatabaseTransaction>, id: i64, representative: Option<i64>) -> Result<Option<i64>> {
    let master_id = match representative {
        None => None,
        Some(parent) => {
            let query = "SELECT stock_master_id FROM portfolio_stocks
                WHERE portfolio_id=? AND id=? AND stock_master_id IS NOT NULL AND NOT family_only";
            let row = db
                .conn
                .query_one_raw(sql(&db.conn, query, [db.id.into(), parent.into()]))
                .await?
                .context("같은 원장의 대표 종목을 찾을 수 없습니다")?;
            Some(row.try_get::<i64>("", "stock_master_id")?)
        }
    };
    let query = "SELECT 1 FROM portfolio_stock_sources src JOIN portfolio_stocks s
        ON s.portfolio_id=src.portfolio_id AND s.id=src.stock_id
        WHERE s.portfolio_id=? AND s.id=? AND s.stock_master_id IS NULL AND NOT s.family_only";
    db.conn
        .query_one_raw(sql(&db.conn, query, [db.id.into(), id.into()]))
        .await?
        .context("연결할 원본 종목을 찾을 수 없습니다")?;
    // 수동 해제 후 같은 파일을 다시 가져와도 공유 별칭이 사용자의 선택을 되돌리지 않게 한다.
    db.conn
        .execute_raw(sql(
            &db.conn,
            "UPDATE portfolio_stock_sources SET alias_master_id=?, auto_match=?
        WHERE portfolio_id=? AND stock_id=?",
            [master_id.into(), master_id.is_some().into(), db.id.into(), id.into()],
        ))
        .await?;
    crate::stock_mappings::decide(db, id, master_id.is_some()).await?;
    Ok(master_id)
}

pub enum Match {
    Unique(String),
    Ambiguous,
    Missing,
}

/// 증권사별 확인 내역을 먼저 찾고, 같은 우선순위에 두 티커가 있으면 추정하지 않는다.
pub async fn lookup(
    db: &PortfolioDb<DatabaseTransaction>,
    broker: &str,
    name: &str,
    source_id: Option<i64>,
) -> Result<Match> {
    let query = "SELECT a.broker, m.symbol FROM stock_aliases a
        JOIN stock_master m ON m.id=a.stock_master_id
        WHERE a.broker IN (?, '') AND a.alias_name=?
        AND NOT EXISTS (SELECT 1 FROM portfolio_stock_sources
                        WHERE portfolio_id=? AND stock_id=? AND NOT auto_match)
        ORDER BY (a.broker=''), a.stock_master_id LIMIT 2";
    let found = db
        .conn
        .query_all_raw(sql(
            &db.conn,
            query,
            [broker.trim().into(), name.trim().into(), db.id.into(), source_id.into()],
        ))
        .await?;
    let Some(first) = found.first() else {
        return Ok(Match::Missing);
    };
    // 대소문자가 달라도 둘 다 증권사별 별칭이거나 둘 다 공통 별칭이면 우선순위가 같다.
    if let Some(second) = found.get(1)
        && second.try_get::<String>("", "broker")?.is_empty() == first.try_get::<String>("", "broker")?.is_empty()
    {
        return Ok(Match::Ambiguous);
    }
    Ok(Match::Unique(first.try_get("", "symbol")?))
}

/// 공인 시세의 표기를 별칭으로 등록하되 기존 표준명과 거래소는 덮어쓰지 않는다.
pub async fn confirm_listing(
    conn: &DatabaseTransaction,
    symbol: &str,
    name: &str,
    exchange: Option<&str>,
) -> Result<i64> {
    let key = canonical_symbol(symbol);
    let item = crate::stock_listings::register(conn, name, &key, exchange, "naver").await?;
    publish_alias(conn, "", name, item.id, "naver").await?;
    Ok(item.id)
}
