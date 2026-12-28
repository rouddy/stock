//! 이미 보유한 미확인 주식만 검사한다. 공유 별칭이 하나로 확정된 경우에도 사용자가 선택해야 적용한다.
use super::*;
use crate::{
    entity::stock_mapping,
    model::{EQUITY, Portfolio},
    stock_catalog::Match,
    stock_mappings,
};
use sea_orm::{ColumnTrait, EntityTrait, FromQueryResult, QueryFilter, QueryOrder};
use serde::Serialize;
use std::collections::BTreeSet;

type Txn = PortfolioDb<DatabaseTransaction>;

pub(super) fn routes() -> Vec<Route> {
    routes![review, apply]
}

#[derive(Serialize, FromQueryResult)]
struct Event {
    stock_id: i64,
    name: String,
    action: String,
    detail: String,
    changed_at: String,
}

#[derive(Serialize)]
struct Candidate {
    id: i64,
    revision: String,
    source_revision: String,
    target_revision: Option<String>,
    symbol: Option<String>,
    target_id: Option<i64>,
    reason: String,
}

async fn candidates(txn: &Txn, p: &Portfolio) -> anyhow::Result<Vec<Candidate>> {
    let records = stock_mapping::Entity::find()
        .filter(stock_mapping::Column::PortfolioId.eq(txn.id))
        .order_by_asc(stock_mapping::Column::Id)
        .all(&txn.conn)
        .await?;
    let blocked: BTreeSet<i64> = txn
        .conn
        .query_all_raw(txn.statement(
            "SELECT stock_id FROM portfolio_stock_sources WHERE portfolio_id=? AND NOT auto_match",
        ))
        .await?
        .into_iter()
        .map(|row| row.try_get_by_index(0))
        .collect::<Result<_, _>>()?;
    let mut candidates = vec![];
    for source in p.stocks.iter().filter(|s| {
        s.asset_class == EQUITY && !s.family_only && s.symbol.is_none() && s.parent_id.is_none()
    }) {
        let positions: Vec<_> = p
            .holdings
            .iter()
            .filter(|h| h.stock_id == source.id && model::has_balance(h.quantity, h.market_value))
            .collect();
        if positions.is_empty() {
            continue;
        }
        let own: Vec<_> = records.iter().filter(|r| r.stock_id == source.id).collect();
        let mut contexts = BTreeSet::new();
        for h in &positions {
            let broker = p
                .accounts
                .iter()
                .find(|a| Some(a.id) == h.account_id)
                .map_or("", |a| &a.company);
            contexts.insert((broker, source.name.as_str()));
            for r in own
                .iter()
                .filter(|r| Some(r.account_id) == h.account_id && r.currency == h.currency)
            {
                contexts.insert((broker, r.raw_name.as_str()));
            }
        }
        let mut codes = BTreeSet::new();
        let mut missing = false;
        let mut ambiguous = false;
        for (broker, name) in &contexts {
            match stock_catalog::lookup(txn, broker, name, Some(source.id)).await? {
                Match::Unique(code) => {
                    codes.insert(code);
                }
                Match::Ambiguous => ambiguous = true,
                Match::Missing => missing = true,
            }
        }
        let code = codes.first();
        let parent = code.and_then(|symbol| Stock::by_symbol(&p.stocks, symbol));
        let mut listing_issue = None;
        if let Some(symbol) = code {
            for currency in positions
                .iter()
                .map(|p| &p.currency)
                .collect::<BTreeSet<_>>()
            {
                listing_issue =
                    crate::stock_listings::automatic_conflict(&txn.conn, symbol, currency).await?;
                if listing_issue.is_some() {
                    break;
                }
            }
        }
        let conflicting_name = p.stocks.iter().any(|s| {
            s.symbol.is_some()
                && s.name.eq_ignore_ascii_case(&source.name)
                && Some(s.id) != parent.map(|t| t.id)
        });
        let hold = if blocked.contains(&source.id) || own.iter().any(|r| r.status == "blocked") {
            Some("직접 해제한 원본입니다")
        } else if own.iter().any(|r| r.status == "conflict") {
            Some("가져오기 충돌을 먼저 확인하세요")
        } else if ambiguous || codes.len() > 1 {
            Some("같은 이름의 티커가 여러 개입니다")
        } else if code.is_none() {
            Some("일치하는 공유 별칭이 없습니다")
        } else if missing {
            Some("계좌별 후보가 다릅니다. 계좌를 분리해 확인하세요")
        } else if listing_issue.is_some() {
            listing_issue.as_deref()
        } else if conflicting_name
            || parent
                .is_some_and(|s| s.family_only || s.asset_class != EQUITY || s.parent_id.is_some())
        {
            Some("원장의 동명 종목 또는 기존 분류를 확인하세요")
        } else {
            None
        };
        let source_revision = personal::revision(p, source)?;
        let target_revision = parent.map(|s| personal::revision(p, s)).transpose()?;
        let revision = model::fingerprint(&(
            &source_revision,
            &target_revision,
            &own,
            &contexts,
            &codes,
            hold,
        ))?;
        candidates.push(Candidate {
            id: source.id,
            revision,
            source_revision,
            target_revision,
            symbol: code.filter(|_| hold.is_none()).cloned(),
            target_id: parent.filter(|_| hold.is_none()).map(|s| s.id),
            reason: hold
                .unwrap_or(if parent.is_some() {
                    "대표 설정을 유지하고 연결"
                } else {
                    "원본에 티커 등록"
                })
                .into(),
        });
    }
    Ok(candidates)
}

#[get("/me/stocks/recheck")]
async fn review(user: auth::User, db: &State<DatabaseConnection>) -> JsonApiResult {
    let txn = PortfolioDb::new(db.inner().clone(), user.portfolio_id)
        .begin()
        .await
        .map_err(auth::internal)?;
    let p = model::load_raw_portfolio(&txn)
        .await
        .map_err(auth::internal)?;
    let rows = candidates(&txn, &p).await.map_err(auth::internal)?;
    let history = Event::find_by_statement(txn.statement(
        "SELECT stock_id,name,action,detail,changed_at FROM portfolio_stock_events
         WHERE portfolio_id=? ORDER BY id DESC LIMIT 100",
    ))
    .all(&txn.conn)
    .await
    .map_err(auth::internal)?;
    txn.commit().await.map_err(auth::internal)?;
    to_json_response(&json!({"rows":rows,"history":history}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    id: i64,
    revision: String,
}

#[post("/me/stocks/recheck", format = "json", data = "<input>")]
async fn apply(
    user: auth::User,
    db: &State<DatabaseConnection>,
    input: Json<Vec<Choice>>,
) -> JsonApiResult {
    let txn = begin_user_write(db, &user).await?;
    let p = model::load_raw_portfolio(&txn)
        .await
        .map_err(auth::internal)?;
    let rows = candidates(&txn, &p).await.map_err(auth::internal)?;
    let mut ids = BTreeSet::new();
    let mut promotions = BTreeSet::new();
    if input.is_empty() {
        return Err((Status::BadRequest, "적용할 종목을 선택하세요".into()));
    }
    for choice in input.iter() {
        let stale = || {
            (
                Status::Conflict,
                "잔고나 연결 후보가 바뀌었습니다. 재검사하세요".into(),
            )
        };
        let row = rows
            .iter()
            .find(|r| r.id == choice.id && r.revision == choice.revision)
            .ok_or_else(stale)?;
        let code = row.symbol.as_deref().ok_or_else(stale)?;
        if !ids.insert(row.id) || (row.target_id.is_none() && !promotions.insert(code)) {
            return Err((Status::Conflict,"같은 티커를 새로 등록할 원본은 하나만 선택하세요. 나머지는 재검사 후 연결할 수 있습니다".into()));
        }
        let source = personal::current(&p, row.id, None)?;
        let edit = stock::ActiveModel {
            portfolio_id: Set(txn.id),
            id: Set(row.id),
            updated_at: Set(ops::now()),
            ..Default::default()
        };
        if let Some(target) = row.target_id {
            stock_catalog::link(&txn, row.id, Some(target))
                .await
                .map_err(auth::internal)?;
            edit.update(&txn.conn).await.map_err(auth::internal)?;
        } else {
            stock_catalog::save(
                &txn,
                Some(row.id),
                edit,
                &source.name,
                Some(code),
                source.display_name.as_deref(),
            )
            .await
            .map_err(auth::internal)?;
            stock_mappings::decide(&txn, row.id, true)
                .await
                .map_err(auth::internal)?;
        }
        stock_mappings::event(
            &txn,
            row.id,
            &source.name,
            "재검사 적용",
            &format!("{} · {code}", row.reason),
        )
        .await
        .map_err(auth::internal)?;
    }
    txn.commit().await.map_err(auth::internal)?;
    to_json_response(&json!({"applied":ids}))
}
