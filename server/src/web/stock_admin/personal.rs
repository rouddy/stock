//! 로그인한 사람의 원장만 대상으로 한다. 가족 통합 보기에서도 다른 계좌의 잔고나 설정을 사용하지 않는다.
use super::*;
use crate::model::{EQUITY, Portfolio};

pub(super) fn routes() -> Vec<Route> {
    routes![
        stocks,
        ticker_quote,
        save_ticker,
        parent,
        display_name,
        split
    ]
}

pub(super) fn revision(p: &Portfolio, stock: &Stock) -> anyhow::Result<String> {
    let holdings: Vec<_> = p
        .holdings
        .iter()
        .filter(|h| h.stock_id == stock.id)
        .collect();
    model::fingerprint(&(
        stock,
        holdings,
        model::named_sector_allocations(&stock.sector_weights, &p.sectors),
    ))
}

pub(super) fn current<'a>(
    p: &'a Portfolio,
    id: i64,
    expected: Option<&str>,
) -> Result<&'a Stock, auth::HttpError> {
    let stock = p
        .stocks
        .iter()
        .find(|s| s.id == id && !s.family_only)
        .ok_or((
            Status::NotFound,
            "내 원장에서 종목을 찾을 수 없습니다".into(),
        ))?;
    if let Some(expected) = expected
        && revision(p, stock).map_err(auth::internal)? != expected
    {
        return Err((
            Status::Conflict,
            "종목이나 잔고가 변경됐습니다. 목록을 새로고침하세요".into(),
        ));
    }
    Ok(stock)
}

pub(super) async fn list(user: &auth::User, db: &DatabaseConnection) -> JsonApiResult {
    let txn = PortfolioDb::new(db.clone(), user.portfolio_id)
        .begin()
        .await
        .map_err(auth::internal)?;
    let mut p = model::load_raw_portfolio(&txn)
        .await
        .map_err(auth::internal)?;
    txn.commit().await.map_err(auth::internal)?;
    p.stocks.retain(|s| !s.family_only);
    p.stocks
        .sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
    let mut rows = vec![];
    for stock in &p.stocks {
        let positions: Vec<_> = p
            .holdings
            .iter()
            .filter(|h| h.stock_id == stock.id && model::has_balance(h.quantity, h.market_value))
            .map(|h| {
                let account = p.accounts.iter().find(|a| Some(a.id) == h.account_id);
                json!({
                    "account_id": h.account_id, "company": account.map(|a| &a.company),
                    "account_number": account.map(|a| &a.account_number), "quantity": h.quantity,
                    "currency": h.currency, "market_value": h.market_value,
                })
            })
            .collect();
        rows.push(json!({
            "id": stock.id, "name": stock.name, "symbol": stock.symbol, "asset_class": stock.asset_class,
            "symbol_key": stock.symbol.as_deref().map(research::canonical_symbol),
            "parent_id": stock.parent_id, "display_name": stock.display_name,
            "sector_allocations": model::named_sector_allocations(&stock.sector_weights, &p.sectors),
            "target_weight": stock.target_weight, "note": stock.note, "positions": positions, "revision": revision(&p, stock).map_err(auth::internal)?,
        }));
    }
    to_json_response(&rows)
}

#[get("/me/stocks")]
async fn stocks(user: auth::User, db: &State<DatabaseConnection>) -> JsonApiResult {
    list(&user, db).await
}

#[post("/me/stocks/ticker-quote", format = "json", data = "<input>")]
async fn ticker_quote(_user: auth::User, input: Json<TickerLookup>) -> JsonApiResult {
    to_json_response(&checked_ticker_quote(&input.symbol).await?)
}

#[post("/me/stocks/<id>/ticker", format = "json", data = "<input>")]
async fn save_ticker(
    user: auth::User,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<TickerUpdate>,
) -> JsonApiResult {
    let editor = Editor::personal(&user, cfg, input.expected_revision.as_deref())?
        .with_share(input.share_broker.as_deref())?;
    let quote = checked_ticker_quote(&input.symbol).await?;
    save_checked_ticker(db, editor, id, &input.expected_symbol, &quote).await?;
    to_json_response(&quote)
}

#[post("/me/stocks/<id>/parent", format = "json", data = "<input>")]
async fn parent(
    user: auth::User,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<ParentUpdate>,
) -> JsonApiResult {
    let editor = Editor::personal(&user, cfg, input.expected_revision.as_deref())?
        .with_share(input.share_broker.as_deref())?;
    save_parent(db, editor, id, &input).await
}

#[post("/me/stocks/<id>/display-name", format = "json", data = "<input>")]
async fn display_name(
    user: auth::User,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<DisplayNameUpdate>,
) -> JsonApiResult {
    let editor = Editor::personal(&user, cfg, input.expected_revision.as_deref())?;
    save_display_name(db, editor, id, &input).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Split {
    account_id: i64,
    expected_revision: String,
}

/// 과거 여러 계좌가 같은 무티커 종목을 참조했다면 선택한 계좌만 먼저 분리할 수 있다.
#[post("/me/stocks/<id>/split", format = "json", data = "<input>")]
async fn split(
    user: auth::User,
    db: &State<DatabaseConnection>,
    id: i64,
    input: Json<Split>,
) -> JsonApiResult {
    let txn = begin_user_write(db, &user).await?;
    let p = model::load_raw_portfolio(&txn)
        .await
        .map_err(auth::internal)?;
    let source = current(&p, id, Some(&input.expected_revision))?;
    let balances: Vec<_> = p
        .holdings
        .iter()
        .filter(|h| h.stock_id == id && model::has_balance(h.quantity, h.market_value))
        .map(|h| h.account_id)
        .collect();
    if source.asset_class != EQUITY
        || source.symbol.is_some()
        || source.parent_id.is_some()
        || !balances.contains(&Some(input.account_id))
        || balances.iter().all(|a| *a == Some(input.account_id))
    {
        return Err((
            Status::BadRequest,
            "여러 계좌에 잔고가 있는 미연결 주식만 분리할 수 있습니다".into(),
        ));
    }
    let now = ops::now();
    let row = stock::ActiveModel {
        family_only: Set(false),
        asset_class: Set(source.asset_class.clone()),
        target_weight: Set(None),
        exposures: Set(serde_json::to_string(&source.exposures).map_err(auth::internal)?),
        strategy_tags: Set(serde_json::to_string(&source.strategy_tags).map_err(auth::internal)?),
        note: Set(source.note.clone()),
        created_at: Set(now.clone()),
        updated_at: Set(now),
        ..Default::default()
    };
    let new_id = stock_catalog::save(
        &txn,
        None,
        row,
        &source.name,
        None,
        source.display_name.as_deref(),
    )
    .await
    .map_err(auth::internal)?;
    ops::replace_stock_sectors(&txn, new_id, &source.sector_weights)
        .await
        .map_err(auth::internal)?;
    for query in [
        "UPDATE portfolio_holdings SET stock_id=? WHERE portfolio_id=? AND stock_id=? AND account_id=?",
        "UPDATE portfolio_stock_mappings SET stock_id=? WHERE portfolio_id=? AND stock_id=? AND account_id=?",
    ] {
        txn.conn
            .execute_raw(stock_catalog::sql(
                &txn.conn,
                query,
                [
                    new_id.into(),
                    txn.id.into(),
                    id.into(),
                    input.account_id.into(),
                ],
            ))
            .await
            .map_err(auth::internal)?;
    }
    crate::stock_mappings::event(
        &txn,
        id,
        &source.name,
        "계좌 분리",
        &format!("계좌 ID {} → 원본 ID {new_id}", input.account_id),
    )
    .await
    .map_err(auth::internal)?;
    txn.commit().await.map_err(auth::internal)?;
    to_json_response(&json!({"id":new_id}))
}
