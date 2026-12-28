//! 시스템 관리자는 공통 행을 직접 관리한다. 개인 원장의 원본, 전략, 잔고는 수정하지 않는다.
use rocket::{Route, State, delete, get, http::Status, post, routes, serde::json::Json};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, FromQueryResult, SqlErr, TransactionTrait,
};
use serde::{Deserialize, Serialize};

use super::{JsonApiResult, begin_user_write, to_json_response};
use crate::{
    auth::{HttpError, SystemAdmin, internal},
    research::canonical_symbol,
    stock_listings,
    stock_catalog::{alias_event, sql},
};

pub(super) fn routes() -> Vec<Route> {
    routes![catalog, create_master, update_master, delete_master, create_alias, update_alias, delete_alias]
}

#[derive(Serialize, Deserialize, FromQueryResult, PartialEq)]
struct Master {
    name: String,
    symbol: String,
    exchange: Option<String>,
}

#[derive(Serialize, FromQueryResult)]
struct MasterRow {
    id: i64,
    #[serde(flatten)]
    #[sea_orm(nested)]
    fields: Master,
    in_use: bool,
}

#[derive(Serialize, Deserialize, FromQueryResult, PartialEq)]
struct Alias {
    broker: String,
    alias_name: String,
    stock_master_id: i64,
    // 목록을 연 뒤 연결 대상의 티커가 바뀌었거나 ID가 재사용된 경우를 구분한다.
    symbol: String,
}

#[derive(Serialize, FromQueryResult)]
struct AliasRow {
    #[serde(flatten)]
    #[sea_orm(nested)]
    fields: Alias,
    ambiguous: bool,
    affected: i64,
    source: String,
}

#[derive(Serialize)]
struct Catalog {
    masters: Vec<MasterRow>,
    aliases: Vec<AliasRow>,
    events: Vec<AliasEvent>,
    listings: Vec<stock_listings::Listing>,
    usage: std::collections::BTreeMap<i64,i64>,
}

#[derive(Serialize, FromQueryResult)]
struct AliasEvent {
    broker: String,
    alias_name: String,
    stock_master_id: i64,
    symbol: String,
    action: String,
    source: String,
    changed_at: String,
}

// 원장의 소유자, 보유량, 전략 등은 조회하지 않는다.
const MASTERS: &str = "SELECT m.id,m.name,m.symbol,m.exchange,
    EXISTS (SELECT 1 FROM portfolio_stocks p WHERE p.stock_master_id=m.id) AS in_use
    FROM stock_master m";
const ALIASES: &str = "SELECT a.broker,a.alias_name,a.stock_master_id,m.symbol,
    EXISTS (SELECT 1 FROM stock_aliases b WHERE b.broker=a.broker AND b.alias_name=a.alias_name
        AND b.stock_master_id<>a.stock_master_id) AS ambiguous,
    (SELECT COUNT(*) FROM portfolio_stock_mappings x JOIN portfolio_accounts c
      ON c.id=x.account_id AND c.portfolio_id=x.portfolio_id
      WHERE x.raw_name=a.alias_name AND (a.broker='' OR a.broker=c.company)
        AND x.status='observed') AS affected,
    COALESCE((SELECT e.source FROM stock_alias_events e WHERE e.broker=a.broker AND e.alias_name=a.alias_name
        AND e.stock_master_id=a.stock_master_id ORDER BY e.id DESC LIMIT 1),'migration') AS source
    FROM stock_aliases a JOIN stock_master m ON m.id=a.stock_master_id";

#[get("/admin/stock-catalog")]
async fn catalog(_admin: SystemAdmin, db: &State<DatabaseConnection>) -> JsonApiResult {
    let txn = db.begin().await.map_err(internal)?;
    let masters = MasterRow::find_by_statement(sql(&txn, &format!("{MASTERS} ORDER BY m.symbol"), []))
        .all(&txn)
        .await
        .map_err(internal)?;
    let aliases = AliasRow::find_by_statement(sql(
        &txn,
        &format!("{ALIASES} ORDER BY a.alias_name,a.broker,a.stock_master_id"),
        [],
    ))
    .all(&txn)
    .await
    .map_err(internal)?;
    let events = AliasEvent::find_by_statement(sql(&txn,
        "SELECT broker,alias_name,stock_master_id,symbol,action,source,changed_at
         FROM stock_alias_events ORDER BY id DESC LIMIT 100",[])).all(&txn).await.map_err(internal)?;
    let usage = txn.query_all_raw(sql(&txn,"SELECT stock_master_id,COUNT(*) AS n FROM portfolio_stocks
        WHERE stock_master_id IS NOT NULL GROUP BY stock_master_id",[])).await.map_err(internal)?
        .into_iter().map(|row| Ok((row.try_get("", "stock_master_id")?,row.try_get("", "n")?)))
        .collect::<Result<_,DbErr>>().map_err(internal)?;
    let listings = stock_listings::history(&txn).await.map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    to_json_response(&Catalog { masters, aliases, events, listings, usage })
}

#[derive(Deserialize)]
struct Update<T> {
    expected: T,
    value: T,
}

#[derive(Deserialize)]
struct Delete<T> {
    expected: T,
}

fn stale() -> HttpError {
    (
        Status::Conflict,
        "공통 종목이나 별칭이 변경됐습니다. 목록을 새로고침하세요".into(),
    )
}

fn write_error(err: DbErr) -> HttpError {
    match err.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => {
            (Status::Conflict, "같은 티커 또는 별칭 연결이 이미 있습니다".into())
        }
        Some(SqlErr::ForeignKeyConstraintViolation(_)) => stale(),
        _ => internal(err),
    }
}

fn field(value: &str, label: &str, required: bool) -> Result<String, HttpError> {
    let text = value.trim();
    if (required && text.is_empty()) || text.chars().count() > 255 || value.chars().any(char::is_control) {
        return Err((
            Status::BadRequest,
            format!("{label} 항목을 줄바꿈 없이 255자 이내로 입력하세요"),
        ));
    }
    Ok(text.to_owned())
}

async fn current_master(txn: &DatabaseTransaction, id: i64, expected: &Master) -> Result<MasterRow, HttpError> {
    MasterRow::find_by_statement(sql(txn, &format!("{MASTERS} WHERE m.id=?"), [id.into()]))
        .one(txn)
        .await
        .map_err(internal)?
        .filter(|row| row.fields == *expected)
        .ok_or_else(stale)
}

async fn check_symbol(txn:&DatabaseTransaction, symbol:&str, except:i64) -> Result<(), HttpError> {
    if symbol.is_empty() || symbol.len()>255 || !symbol.split('.').all(|p|!p.is_empty() && p.bytes().all(|c|c.is_ascii_alphanumeric())) {
        return Err((Status::BadRequest, "올바른 종목 티커를 입력하세요".into()));
    }
    let others = txn.query_all_raw(sql(txn, "SELECT symbol FROM stock_master WHERE id<>?", [except.into()]))
        .await.map_err(internal)?;
    for other in others {
        let code: String = other.try_get("", "symbol").map_err(internal)?;
        if canonical_symbol(&code) == symbol {
            return Err((Status::Conflict, format!("{code} 티커는 다른 공통 종목에서 사용 중입니다")));
        }
    }
    Ok(())
}

fn market(symbol:&str,exchange:Option<&str>) -> Result<Option<String>,HttpError> {
    let hint=crate::stock_catalog::exchange_hint(&symbol.to_ascii_uppercase());
    if stock_listings::different_market(hint,exchange) {
        return Err((Status::BadRequest,"티커 접미사와 거래소가 일치하지 않습니다".into()));
    }
    Ok(exchange.or(hint).map(str::to_owned))
}

#[derive(Deserialize)]
struct NewMaster {
    value: Master,
    #[serde(default)]
    confirm_reuse: bool,
}

#[post("/admin/stock-masters/create",format="json",data="<input>")]
async fn create_master(admin:SystemAdmin, db:&State<DatabaseConnection>,input:Json<NewMaster>)->Result<Status,HttpError>{
    let txn = begin_user_write(db, &admin.0).await?.conn;
    let name=field(&input.value.name,"표준명",true)?;
    let symbol=field(&input.value.symbol,"티커",true)?;
    let key=canonical_symbol(&symbol);
    check_symbol(&txn,&key,-1).await?;
    let exchange=field(input.value.exchange.as_deref().unwrap_or(""),"거래소",true)?;
    let exchange=market(&symbol,Some(&exchange))?;
    if !input.confirm_reuse && stock_listings::conflict(&txn,&symbol,exchange.as_deref(),true).await.map_err(internal)?.is_some() {
        return Err((Status::Conflict,"과거에 쓰던 코드입니다. 다른 상장 종목으로 재사용하는지 확인하세요".into()));
    }
    txn.execute_raw(sql(&txn,"INSERT INTO stock_master(name,symbol,exchange) VALUES (?,?,?)",
        [name.into(),key.as_str().into(),exchange.into()])).await.map_err(write_error)?;
    let row = txn.query_one_raw(sql(&txn,"SELECT id FROM stock_master WHERE symbol=?",[key.into()])).await.map_err(internal)?.ok_or_else(stale)?;
    stock_listings::start(&txn,row.try_get("","id").map_err(internal)?,"admin").await.map_err(internal)?;
    txn.commit().await.map_err(write_error)?;
    Ok(Status::NoContent)
}

#[post("/admin/stock-masters/<id>", format = "json", data = "<body>")]
async fn update_master(
    admin: SystemAdmin,
    db: &State<DatabaseConnection>,
    id: i64,
    body: Json<Update<Master>>,
) -> Result<Status, HttpError> {
    let Update { expected, value } = body.into_inner();
    let name = field(&value.name, "표준명", true)?;
    let exchange = field(value.exchange.as_deref().unwrap_or_default(), "거래소", false)?;
    let exchange = (!exchange.is_empty()).then_some(exchange);
    let mut symbol = field(&value.symbol, "티커", true)?;
    let txn = begin_user_write(db, &admin.0).await?.conn;
    current_master(&txn, id, &expected).await?;
    // 이관 시 별도 행으로 보존한 접미사는 다른 필드만 수정할 때 그대로 둔다.
    let exchange = if symbol != expected.symbol {
        let key=canonical_symbol(&symbol);
        check_symbol(&txn,&key,id).await?;
        if txn.query_one_raw(sql(&txn,"SELECT 1 FROM stock_listings WHERE code_key=? AND valid_to IS NOT NULL
            AND (stock_master_id IS NULL OR stock_master_id<>?) LIMIT 1",[key.as_str().into(), id.into()]))
            .await.map_err(internal)?.is_some() {
            return Err((Status::Conflict,"다른 종목의 과거 코드는 공통 종목 추가에서 재사용 여부를 확인하세요".into()));
        }
        let resolved=market(&symbol,exchange.as_deref())?;
        symbol=key;
        resolved
    } else { exchange };
    if name != expected.name {
        stock_listings::preserve_names(&txn,id,&expected.name).await.map_err(internal)?;
    }
    stock_listings::close(&txn,id).await.map_err(internal)?;
    txn.execute_raw(sql(
        &txn,
        "UPDATE stock_master SET name=?,symbol=?,exchange=? WHERE id=?",
        [name.into(), symbol.into(), exchange.into(), id.into()],
    ))
    .await
    .map_err(write_error)?;
    stock_listings::start(&txn,id,"admin").await.map_err(internal)?;
    txn.commit().await.map_err(write_error)?;
    Ok(Status::NoContent)
}

#[delete("/admin/stock-masters/<id>", format = "json", data = "<body>")]
async fn delete_master(
    admin: SystemAdmin,
    db: &State<DatabaseConnection>,
    id: i64,
    body: Json<Delete<Master>>,
) -> Result<Status, HttpError> {
    let txn = begin_user_write(db, &admin.0).await?.conn;
    if current_master(&txn, id, &body.expected).await?.in_use {
        return Err((
            Status::Conflict,
            "원장에서 사용 중인 공통 종목은 삭제할 수 없습니다".into(),
        ));
    }
    if txn
        .query_one_raw(sql(
            &txn,
            "SELECT 1 FROM stock_aliases WHERE stock_master_id=? LIMIT 1",
            [id.into()],
        ))
        .await
        .map_err(internal)?
        .is_some()
    {
        return Err((Status::Conflict, "연결된 별칭을 먼저 변경하거나 삭제하세요".into()));
    }
    stock_listings::close(&txn,id).await.map_err(internal)?;
    txn.execute_raw(sql(&txn, "DELETE FROM stock_master WHERE id=?", [id.into()]))
        .await
        .map_err(write_error)?;
    txn.commit().await.map_err(write_error)?;
    Ok(Status::NoContent)
}

async fn check_alias(txn: &DatabaseTransaction, expected: &Alias) -> Result<(), HttpError> {
    // 복합 키 비교는 DB에서 대소문자를 무시할 수 있어 조회한 원문까지 비교한다.
    let query = format!("{ALIASES} WHERE a.broker=? AND a.alias_name=? AND a.stock_master_id=?");
    let row = Alias::find_by_statement(sql(
        txn,
        &query,
        [
            expected.broker.as_str().into(),
            expected.alias_name.as_str().into(),
            expected.stock_master_id.into(),
        ],
    ))
    .one(txn)
    .await
    .map_err(internal)?;
    if row.as_ref() != Some(expected) {
        return Err(stale());
    }
    Ok(())
}

async fn check_target(txn: &DatabaseTransaction, value: &Alias) -> Result<(),HttpError> {
    let row = txn.query_one_raw(sql(txn, "SELECT symbol FROM stock_master WHERE id=?", [value.stock_master_id.into()]))
        .await.map_err(internal)?.ok_or_else(stale)?;
    if row.try_get::<String>("","symbol").map_err(internal)? != value.symbol {
        return Err(stale());
    }
    Ok(())
}

#[post("/admin/stock-aliases/create", format = "json", data = "<value>")]
async fn create_alias(admin: SystemAdmin, db: &State<DatabaseConnection>, value: Json<Alias>) -> Result<Status,HttpError> {
    let broker = field(&value.broker, "증권사", false)?;
    let name = field(&value.alias_name, "별칭", true)?;
    let txn = begin_user_write(db, &admin.0).await?.conn;
    check_target(&txn,&value).await?;
    txn.execute_raw(sql(&txn, "INSERT INTO stock_aliases(broker,alias_name,stock_master_id) VALUES(?,?,?)",
        [broker.as_str().into(),name.as_str().into(),value.stock_master_id.into()])).await.map_err(write_error)?;
    alias_event(&txn,&broker,&name,value.stock_master_id,"share","admin").await.map_err(internal)?;
    txn.commit().await.map_err(write_error)?;
    Ok(Status::NoContent)
}

#[post("/admin/stock-aliases", format = "json", data = "<body>")]
async fn update_alias(
    admin: SystemAdmin,
    db: &State<DatabaseConnection>,
    body: Json<Update<Alias>>,
) -> Result<Status, HttpError> {
    let Update { expected, value } = body.into_inner();
    let broker = field(&value.broker, "증권사", false)?;
    let name = field(&value.alias_name, "별칭", true)?;
    let txn = begin_user_write(db, &admin.0).await?.conn;
    check_alias(&txn, &expected).await?;
    check_target(&txn,&value).await?;
    alias_event(&txn,&expected.broker,&expected.alias_name,expected.stock_master_id,"stop","admin").await.map_err(internal)?;
    alias_event(&txn,&broker,&name,value.stock_master_id,"share","admin").await.map_err(internal)?;
    txn.execute_raw(sql(
        &txn,
        "UPDATE stock_aliases SET broker=?,alias_name=?,stock_master_id=?
        WHERE broker=? AND alias_name=? AND stock_master_id=?",
        [
            broker.into(),
            name.into(),
            value.stock_master_id.into(),
            expected.broker.into(),
            expected.alias_name.into(),
            expected.stock_master_id.into(),
        ],
    ))
    .await
    .map_err(write_error)?;
    txn.commit().await.map_err(write_error)?;
    Ok(Status::NoContent)
}

#[delete("/admin/stock-aliases", format = "json", data = "<body>")]
async fn delete_alias(
    admin: SystemAdmin,
    db: &State<DatabaseConnection>,
    body: Json<Delete<Alias>>,
) -> Result<Status, HttpError> {
    let txn = begin_user_write(db, &admin.0).await?.conn;
    let alias = body.into_inner().expected;
    check_alias(&txn, &alias).await?;
    alias_event(&txn,&alias.broker,&alias.alias_name,alias.stock_master_id,"stop","admin").await.map_err(internal)?;
    txn.execute_raw(sql(
        &txn,
        "DELETE FROM stock_aliases WHERE broker=? AND alias_name=? AND stock_master_id=?",
        [
            alias.broker.into(),
            alias.alias_name.into(),
            alias.stock_master_id.into(),
        ],
    ))
    .await
    .map_err(write_error)?;
    txn.commit().await.map_err(write_error)?;
    Ok(Status::NoContent)
}
