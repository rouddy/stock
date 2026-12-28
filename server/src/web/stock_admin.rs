//! 내 원장 정정과 시스템 관리자의 공통 종목 관리를 구분한다.
use rocket::{Route, State, get, http::Status, post, routes, serde::json::Json};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, Set,
};
use serde::Deserialize;
use serde_json::json;

use super::{AppConfig, JsonApiResult, to_json_response};
use crate::{
    auth,
    entity::stock,
    model::{self, Stock},
    ops, stock_catalog,
    portfolio_db::PortfolioDb,
    research::{self, market_caps},
};

mod catalog;
mod personal;
mod recheck;

pub(super) fn routes() -> Vec<Route> {
    let mut all = routes![
        admin_stocks,
        admin_ticker_quote,
        admin_save_ticker,
        admin_save_parent,
        admin_save_display_name
    ];
    all.extend(catalog::routes());
    all.extend(personal::routes());
    all.extend(recheck::routes());
    all
}

fn require_stock_admin(user: &auth::User) -> Result<(), auth::HttpError> {
    if user.parent_id.is_some() {
        return Err((Status::Forbidden, "관리자만 종목을 관리할 수 있습니다".into()));
    }
    Ok(())
}

#[get("/admin/stocks")]
async fn admin_stocks(user: auth::User, db: &State<DatabaseConnection>) -> JsonApiResult {
    require_stock_admin(&user)?;
    personal::list(&user, db).await
}

#[derive(Deserialize)]
struct TickerLookup {
    symbol: String,
}

async fn checked_ticker_quote(symbol: &str) -> Result<market_caps::TickerQuote, auth::HttpError> {
    let key = market_caps::ticker_lookup_key(symbol).ok_or((
        Status::BadRequest,
        "네이버에서 조회할 수 있는 종목코드 형식을 입력하세요".into(),
    ))?;
    market_caps::ticker_quote(&key)
        .await
        .map_err(|err| {
            eprintln!("[네이버 시세] {err:#}");
            (
                Status::BadGateway,
                "네이버 시세를 불러오지 못했습니다. 잠시 후 다시 시도하세요".into(),
            )
        })?
        .ok_or((
            Status::UnprocessableEntity,
            "이 티커의 네이버 시세를 찾을 수 없습니다".into(),
        ))
}

#[post("/admin/stocks/ticker-quote", format = "json", data = "<input>")]
async fn admin_ticker_quote(user: auth::User, input: Json<TickerLookup>) -> JsonApiResult {
    require_stock_admin(&user)?;
    to_json_response(&checked_ticker_quote(&input.symbol).await?)
}

#[derive(Deserialize)]
struct TickerUpdate {
    share_broker: Option<String>,
    symbol: String,
    expected_symbol: Option<String>,
    expected_revision: Option<String>,
}

#[post("/admin/stocks/<id>/ticker", format = "json", data = "<input>")]
async fn admin_save_ticker(
    user: auth::User,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<TickerUpdate>,
) -> JsonApiResult {
    require_stock_admin(&user)?;
    let quote = checked_ticker_quote(&input.symbol).await?;
    let editor = Editor::admin(&user, cfg).with_share(input.share_broker.as_deref())?;
    save_checked_ticker(db, editor, id, &input.expected_symbol, &quote).await?;
    to_json_response(&quote)
}

#[cfg(test)]
pub(super) async fn save_admin_ticker(
    db: &DatabaseConnection,
    cfg: &AppConfig,
    user: &auth::User,
    id: i64,
    expected_symbol: &Option<String>,
    quote: &market_caps::TickerQuote,
) -> Result<(), auth::HttpError> {
    require_stock_admin(user)?;
    save_checked_ticker(db, Editor::admin(user, cfg), id, expected_symbol, quote).await
}

async fn save_checked_ticker(
    db: &DatabaseConnection, editor: Editor<'_>, id: i64,
    expected_symbol: &Option<String>, quote: &market_caps::TickerQuote,
) -> Result<(), auth::HttpError> {
    let symbol = quote.symbol.as_str();
    edit_stock(db, editor, id, |current, stocks| {
        if current.asset_class != model::EQUITY { return Err((Status::BadRequest, "주식의 티커만 정정할 수 있습니다".into())); }
        if &current.symbol != expected_symbol || current.parent_id.is_some() {
            return Err((
                Status::Conflict,
                "티커나 대표 종목이 변경됐습니다. 종목 목록을 새로고침하세요".into(),
            ));
        }
        if let Some(other) = stocks.iter().find(|stock| {
            stock.id != id
                && stock
                    .symbol
                    .as_deref()
                    .is_some_and(|existing| research::canonical_symbol(existing) == symbol)
        }) {
            return Err((
                Status::Conflict,
                format!("{symbol} 티커는 이미 {} 종목에 등록되어 있습니다", other.name),
            ));
        }
        Ok(Change::Ticker(quote))
    })
    .await
}

#[derive(Deserialize)]
struct ParentUpdate {
    share_broker: Option<String>,
    parent_id: Option<i64>,
    expected_parent_id: Option<i64>,
    expected_parent_symbol: Option<String>,
    expected_target_revision: Option<String>,
    #[serde(default)]
    copy_sectors: bool,
    #[serde(default)]
    copy_target: bool,
    #[serde(default)]
    copy_note: bool,
    reason: Option<String>,
    expected_revision: Option<String>,
}

#[post("/admin/stocks/<id>/parent", format = "json", data = "<input>")]
async fn admin_save_parent(
    user: auth::User,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<ParentUpdate>,
) -> JsonApiResult {
    require_stock_admin(&user)?;
    save_parent(db, Editor::admin(&user,cfg).with_share(input.share_broker.as_deref())?, id, &input).await
}

async fn save_parent(db: &DatabaseConnection, editor: Editor<'_>, id: i64, input: &ParentUpdate) -> JsonApiResult {
    edit_stock(db, editor, id, |current, stocks| {
        if current.symbol.is_some() || current.asset_class != model::EQUITY {
            return Err((
                Status::BadRequest,
                "티커가 없는 주식만 대표 종목에 연결할 수 있습니다".into(),
            ));
        }
        if current.parent_id != input.expected_parent_id {
            return Err((
                Status::Conflict,
                "대표 종목이 변경됐습니다. 종목 목록을 새로고침하세요".into(),
            ));
        }
        if let Some(parent_id) = input.parent_id {
            let parent = stocks
                .iter()
                .find(|s| {
                    s.id == parent_id
                        && !s.family_only
                        && s.asset_class == model::EQUITY
                        && s.id != id
                        && s.parent_id.is_none()
                        && s.symbol.as_deref().is_some_and(|x| !x.trim().is_empty())
                })
                .ok_or((
                    Status::BadRequest,
                    "내 원장에서 티커가 있는 다른 종목을 선택하세요".into(),
                ))?;
            if parent.symbol != input.expected_parent_symbol {
                return Err((
                    Status::Conflict,
                    "선택한 대표 종목의 티커가 변경됐습니다. 종목 목록을 새로고침하세요".into(),
                ));
            }
        }
        Ok(Change::Link(input))
    })
    .await?;
    to_json_response(&json!({"parent_id": input.parent_id}))
}

#[derive(Deserialize)]
struct DisplayNameUpdate {
    display_name: String,
    expected_display_name: Option<String>,
    expected_symbol: String,
    expected_revision: Option<String>,
}

#[post("/admin/stocks/<id>/display-name", format = "json", data = "<input>")]
async fn admin_save_display_name(
    user: auth::User,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<DisplayNameUpdate>,
) -> JsonApiResult {
    require_stock_admin(&user)?;
    save_display_name(db, Editor::admin(&user,cfg), id, &input).await
}

async fn save_display_name(db: &DatabaseConnection, editor: Editor<'_>, id: i64, input: &DisplayNameUpdate) -> JsonApiResult {
    let name = input.display_name.trim();
    let display = (!name.is_empty()).then(|| name.to_owned());
    edit_stock(db, editor, id, |current, _| {
        if current.symbol.is_none() {
            return Err((
                Status::BadRequest,
                "티커가 있는 종목에서 표시명을 변경하세요".into(),
            ));
        }
        if current.symbol.as_deref() != Some(&input.expected_symbol)
            || current.display_name != input.expected_display_name
        {
            return Err((
                Status::Conflict,
                "티커나 표시명이 변경됐습니다. 종목 목록을 새로고침하세요".into(),
            ));
        }
        if name.chars().count() > 255 || name.chars().any(char::is_control) {
            return Err((
                Status::BadRequest,
                "표시명은 줄바꿈 없이 255자 이내로 입력하세요".into(),
            ));
        }
        Ok(Change::Display(display.as_deref()))
    })
    .await?;
    to_json_response(&json!({"display_name": display}))
}

enum Change<'a> {
    Ticker(&'a market_caps::TickerQuote),
    Link(&'a ParentUpdate),
    Display(Option<&'a str>),
}

async fn begin_user_write(
    db: &DatabaseConnection,
    user: &auth::User,
) -> Result<PortfolioDb<DatabaseTransaction>, auth::HttpError> {
    let txn = PortfolioDb::new(db.clone(), user.portfolio_id)
        .begin_write()
        .await
        .map_err(auth::internal)?;
    // 조회 중에 관리 권한을 잃었을 수 있으므로 쓰기 직전에 현재 권한을 잠그고 확인한다.
    let admin_sql = if db.get_database_backend() == DbBackend::MySql {
        "SELECT u.email,u.parent_id,p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id WHERE u.id=? FOR UPDATE"
    } else {
        "SELECT u.email,u.parent_id,p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id WHERE u.id=?"
    };
    let row = txn
        .conn
        .query_one_raw(auth::sql(db, admin_sql, [user.id.into()]))
        .await
        .map_err(auth::internal)?
        .ok_or((Status::Forbidden, "사용자를 확인할 수 없습니다".into()))?;
    if row.try_get::<i64>("", "portfolio_id").map_err(auth::internal)? != user.portfolio_id
        || row.try_get::<String>("", "email").map_err(auth::internal)? != user.email
        || row.try_get::<Option<i64>>("", "parent_id").map_err(auth::internal)? != user.parent_id
    {
        return Err((Status::Forbidden, "사용자 권한이 바뀌었습니다. 새로고침하세요".into()));
    }
    Ok(txn)
}

#[derive(Clone, Copy)]
struct Editor<'a> {
    user: &'a auth::User,
    cfg: &'a AppConfig,
    revision: Option<&'a str>,
    share_broker: Option<&'a str>,
}

impl<'a> Editor<'a> {
    fn admin(user: &'a auth::User, cfg: &'a AppConfig) -> Self {
        Self { user, cfg, revision: None, share_broker: None }
    }

    fn personal(user: &'a auth::User, cfg: &'a AppConfig, revision: Option<&'a str>) -> Result<Self, auth::HttpError> {
        if revision.is_none() {
            return Err((Status::BadRequest, "종목 목록을 먼저 확인하세요".into()));
        }
        Ok(Self { user, cfg, revision, share_broker: None })
    }

    fn with_share(mut self, broker: Option<&'a str>) -> Result<Self, auth::HttpError> {
        if broker.is_some() && !self.user.is_system_admin(self.cfg) {
            return Err((Status::Forbidden, "시스템 관리자만 원본명을 공유할 수 있습니다".into()));
        }
        if let Some(company) = broker && (company.trim() != company || company.chars().count() > 255 || company.chars().any(char::is_control)) {
            return Err((Status::BadRequest, "공유할 증권사를 다시 선택하세요".into()));
        }
        self.share_broker = broker;
        Ok(self)
    }
}

async fn edit_stock<'a>(
    db: &DatabaseConnection,
    editor: Editor<'_>,
    id: i64,
    apply: impl FnOnce(&Stock, &[Stock]) -> Result<Change<'a>, auth::HttpError>,
) -> Result<(), auth::HttpError> {
    let txn = begin_user_write(db, editor.user).await?;
    let ledger = model::load_raw_portfolio(&txn).await.map_err(auth::internal)?;
    let current = personal::current(&ledger, id, editor.revision)?;
    let stocks = &ledger.stocks;
    if let Some(broker) = editor.share_broker && !broker.is_empty() && !ledger.accounts.iter().any(|account| {
        account.company == broker && ledger.holdings.iter().any(|h| h.stock_id == id && h.account_id == Some(account.id)
            && model::has_balance(h.quantity,h.market_value))
    }) {
        return Err((Status::BadRequest, "이 원본에 잔고가 있는 증권사를 선택하세요".into()));
    }
    let edit = stock::ActiveModel {
        portfolio_id: Set(txn.id),
        id: Set(id),
        updated_at: Set(ops::now()),
        ..Default::default()
    };
    let (action, detail) = match apply(current, stocks)? {
        Change::Link(input) => {
            let parent = input.parent_id;
            let copy = input.copy_sectors || input.copy_target || input.copy_note;
            if let Some(target_id) = parent {
                if editor.revision.is_some() && input.expected_target_revision.is_none() {
                    return Err((Status::BadRequest, "대표 종목 설정을 먼저 확인하세요".into()));
                }
                let target = personal::current(&ledger, target_id, input.expected_target_revision.as_deref())?;
                if copy {
                    if editor.revision.is_none() {
                        return Err((Status::BadRequest, "내 원장에서 두 종목의 설정을 비교한 뒤 복사하세요".into()));
                    }
                    copy_settings(&txn, &ledger, current, target, input).await?;
                }
            } else if copy {
                return Err((Status::BadRequest, "연결 해제 시 설정을 복사할 수 없습니다".into()));
            }
            let master = stock_catalog::link(&txn, id, parent).await.map_err(auth::internal)?;
            if let Some(broker) = editor.share_broker {
                let master_id = master.ok_or((Status::BadRequest,"연결을 해제할 때 별칭을 공유할 수 없습니다".into()))?;
                stock_catalog::publish_alias(&txn.conn,broker,&current.name,master_id,"admin").await.map_err(auth::internal)?;
            }
            edit.update(&txn.conn).await.map_err(auth::internal)?;
            let mut detail = format!("대표 ID {} → {}", current.parent_id.map_or("없음".into(),|id| id.to_string()), parent.map_or("없음".into(),|id| id.to_string()));
            if copy {
                let labels = [(input.copy_sectors,"섹터"),(input.copy_target,"목표"),(input.copy_note,"메모")].into_iter()
                    .filter_map(|(copy,label)| copy.then_some(label)).collect::<Vec<_>>().join("·");
                detail.push_str(&format!(" · {labels} 복사 · {}",input.reason.as_deref().unwrap_or_default().trim()));
            }
            (if parent.is_some() { "대표 연결" } else { "연결 해제" },detail)
        }
        Change::Display(display) => {
            stock_catalog::save(&txn, Some(id), edit, &current.name, current.symbol.as_deref(), display)
                .await.map_err(auth::internal)?;
            ("표시명 변경",display.unwrap_or("원본명 사용").to_string())
        }
        Change::Ticker(quote) => {
            let master_id = crate::stock_listings::register(&txn.conn, &quote.name, &quote.symbol, quote.exchange.as_deref(), "naver")
                .await.map_err(listing_error)?.id;
            stock_catalog::save(&txn, Some(id), edit, &current.name, Some(&quote.symbol),
                current.display_name.as_deref()).await.map_err(auth::internal)?;
            crate::stock_mappings::decide(&txn, id, true).await.map_err(auth::internal)?;
            // 선택한 원본만 공유하고 대표에 연결된 다른 원본은 변경하지 않는다.
            if let Some(broker) = editor.share_broker {
                stock_catalog::publish_alias(&txn.conn,broker,&current.name,master_id,"admin").await.map_err(auth::internal)?;
            }
            ("티커 변경",format!("{} → {}",current.symbol.as_deref().unwrap_or("없음"),quote.symbol))
        }
    };
    crate::stock_mappings::event(&txn, id, &current.name, action, &detail).await.map_err(auth::internal)?;
    txn.commit().await.map_err(auth::internal)
}

/// 원본 설정은 유지하고 명시적으로 선택한 항목만 대표에 반영한다. 두 목표 비중을 더하지 않는다.
async fn copy_settings(
    txn: &PortfolioDb<DatabaseTransaction>,
    ledger: &model::Portfolio,
    source: &Stock,
    target: &Stock,
    input: &ParentUpdate,
) -> Result<(), auth::HttpError> {
    let reason = input.reason.as_deref().unwrap_or("").trim();
    if reason.is_empty() || reason.chars().count() > 220 || reason.chars().any(char::is_control) {
        return Err((Status::BadRequest, "설정 복사 사유를 한 줄로 1~220자 입력하세요".into()));
    }
    let update = ops::StockInput {
        id: Some(target.id),
        sector_allocations: input.copy_sectors.then(|| Some(model::named_sector_allocations(&source.sector_weights, &ledger.sectors))),
        target_weight: input.copy_target.then_some(source.target_weight),
        note: input.copy_note.then(|| source.note.clone()),
        sector_change_reason: Some(format!("원본 ID {} 연결 · {reason}", source.id)),
        ..Default::default()
    };
    ops::upsert_stock_in_txn(txn, update, &mut vec![]).await.map_err(auth::internal)?;
    Ok(())
}

pub(super) fn listing_error(err: anyhow::Error) -> auth::HttpError {
    if err.is::<crate::stock_listings::ListingConflict>() {
        (Status::Conflict,err.to_string())
    } else {
        auth::internal(err)
    }
}
