//! 각자 저장한 전략을 명시적으로 공유하고, 선택한 버전만 내 원장에 복사한다.
//! 공유본에는 원장 ID, 계좌·잔고, 시세·환율, 관심 종목이나 종목 메모를 담지 않는다.
use anyhow::Result;
use rocket::{Route, delete, get, http::Status, post, routes, serde::json::Json};
use sea_orm::{ConnectionTrait, DatabaseTransaction};
use serde::{Deserialize, Serialize};

use crate::{
    auth::{self, HttpError, internal, sql},
    family::{self, Scope},
    model::SectorAllocation,
    ops::{self, AssetClassInput, SectorGroupInput, SectorInput, SettingsInput, StockAllocationInput},
    portfolio_db::PortfolioDb,
    seed, summary,
};

type Txn = PortfolioDb<DatabaseTransaction>;

#[derive(Serialize, Deserialize)]
struct Classification {
    name: String,
    symbol: Option<String>,
    asset_class: String,
    sector_allocations: Vec<SectorAllocation>,
    target_weight: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct Template {
    settings: SettingsInput,
    asset_classes: Vec<AssetClassInput>,
    sectors: Vec<SectorInput>,
    sector_groups: Vec<SectorGroupInput>,
    stocks: Vec<Classification>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct ShareOptions {
    include_notes: bool,
    include_stocks: bool,
}

async fn snapshot(txn: &Txn, options: &ShareOptions) -> Result<Template> {
    let strategy = ops::strategy(txn).await?;
    let s = strategy.settings;
    let include_notes = options.include_notes && !s.notes.trim().is_empty();
    let settings = SettingsInput {
        single_holding_max_weight: Some(s.single_holding_max_weight),
        holding_buy_stop_pp: Some(s.holding_buy_stop_pp),
        holding_rebalance_pp: Some(s.holding_rebalance_pp),
        rebalance_band_pp: Some(s.rebalance_band_pp),
        notes: include_notes.then_some(s.notes),
        strategy_revised_at: include_notes.then_some(s.strategy_revised_at),
        ..Default::default()
    };
    let asset_classes = strategy
        .asset_classes
        .into_iter()
        .map(|a| AssetClassInput {
            code: a.code,
            name: Some(a.name),
            target_weight: Some(a.target_weight),
            tolerance_pp: Some(a.tolerance_pp),
            sort_order: Some(a.sort_order),
        })
        .collect();
    let sectors = strategy
        .sectors
        .into_iter()
        .map(|s| SectorInput {
            name: s.name,
            new_name: None,
            description: Some(s.description),
            benchmark_etfs: Some(s.benchmark_etfs),
            target_weight: Some(s.target_weight),
            max_weight: Some(s.max_weight),
            tolerance_pp: Some(s.tolerance_pp),
            sort_order: Some(s.sort_order),
        })
        .collect();
    let sector_groups = strategy
        .sector_groups
        .into_iter()
        .filter(|g| !g.sectors.is_empty())
        .map(|g| SectorGroupInput {
            name: g.name,
            new_name: None,
            description: Some(g.description),
            sectors: Some(g.sectors),
            target_weight: Some(g.target_weight),
            max_weight: Some(g.max_weight),
        })
        .collect();
    let mut stocks = Vec::new();
    if options.include_stocks {
        let (combined, _) = family::combined_in_txn(txn).await?;
        // 다른 구성원에게만 존재하는 미분류 종목과 보유하지 않은 관심 종목은 제외한다.
        for s in summary::stock_views(&combined).into_iter().filter(|s| s.held && s.id > 0) {
            stocks.push(Classification {
                name: s.name,
                symbol: s.symbol,
                asset_class: s.asset_class,
                sector_allocations: s.sector_allocations,
                target_weight: s.target_weight,
            });
        }
    }
    Ok(Template { settings, asset_classes, sectors, sector_groups, stocks })
}

#[derive(Serialize)]
struct Published {
    revision: String,
    author: Option<String>,
    mine: bool,
    shared_at: Option<String>,
    strategy: Template,
}

const EXAMPLE: &str = "example-1";

fn example() -> Published {
    Published {
        revision: EXAMPLE.into(),
        author: None,
        mine: false,
        shared_at: None,
        strategy: Template {
            settings: SettingsInput::default(),
            asset_classes: seed::asset_classes(),
            sectors: seed::sectors(),
            sector_groups: seed::sector_groups(),
            stocks: Vec::new(),
        },
    }
}

// 목록 조회와 복사 시점에 소속을 각각 확인한다. 버전 문자열만으로는 접근할 수 없다.
async fn published(txn: &Txn) -> Result<Vec<Published>> {
    let rows = txn
        .conn
        .query_all_raw(txn.statement(
            "SELECT t.revision,t.shared_at,t.strategy_json,u.email,u.id AS author_id,me.id AS viewer_id
         FROM portfolios p JOIN users me ON me.id=p.user_id
         JOIN users u ON COALESCE(u.parent_id,u.id)=COALESCE(me.parent_id,me.id)
         JOIN family_strategy_templates t ON t.user_id=u.id
         WHERE p.id=? ORDER BY t.shared_at DESC,u.id",
        ))
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(Published {
                revision: row.try_get("", "revision")?,
                author: Some(row.try_get("", "email")?),
                mine: row.try_get::<i64>("", "author_id")? == row.try_get::<i64>("", "viewer_id")?,
                shared_at: Some(row.try_get("", "shared_at")?),
                strategy: serde_json::from_str(&row.try_get::<String>("", "strategy_json")?)?,
            })
        })
        .collect()
}

#[get("/strategy/templates")]
async fn templates(scope: Scope) -> Result<Json<Vec<Published>>, HttpError> {
    let txn = scope.inner().begin().await.map_err(internal)?;
    let mut list = published(&txn).await.map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    list.push(example());
    Ok(Json(list))
}

#[post("/family/strategy", format = "json", data = "<options>")]
async fn share(scope: Scope, options: Json<ShareOptions>) -> Result<Status, HttpError> {
    let db = scope.inner();
    let txn = db.begin_write().await.map_err(internal)?;
    let members = family::members(&txn).await.map_err(internal)?;
    let me = members
        .iter()
        .find(|u| u.portfolio_id == txn.id)
        .filter(|_| members.len() > 1)
        .ok_or((Status::Conflict, "가족 구성원이 있어야 공유할 수 있습니다".into()))?;
    let template = snapshot(&txn, &options).await.map_err(internal)?;
    let data = serde_json::to_string(&template).map_err(internal)?;
    let revision = auth::random().map_err(internal)?;
    txn.conn
        .execute_raw(sql(&db.conn, "DELETE FROM family_strategy_templates WHERE user_id=?", [me.id.into()]))
        .await
        .map_err(internal)?;
    txn.conn
        .execute_raw(sql(
            &db.conn,
            "INSERT INTO family_strategy_templates(user_id,revision,shared_at,strategy_json) VALUES(?,?,?,?)",
            [me.id.into(), revision.into(), ops::now().into(), data.into()],
        ))
        .await
        .map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    Ok(Status::NoContent)
}

#[delete("/family/strategy")]
async fn unshare(scope: Scope) -> Result<Status, HttpError> {
    let txn = scope.inner().begin_write().await.map_err(internal)?;
    txn.conn
        .execute_raw(txn.statement(
            "DELETE FROM family_strategy_templates WHERE user_id=(SELECT user_id FROM portfolios WHERE id=?)",
        ))
        .await
        .map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    Ok(Status::NoContent)
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyRequest {
    revision: String,
    #[serde(default)]
    include_notes: bool,
    #[serde(default)]
    include_stocks: bool,
}

#[derive(Serialize)]
struct CopyResult {
    stocks_copied: usize,
    stocks_skipped: usize,
    warnings: Vec<String>,
}

async fn apply(txn: &Txn, mut template: Template, input: &CopyRequest) -> Result<CopyResult> {
    // 자산군 코드는 공통 키이고, 섹터·그룹 이름은 받는 사람의 원장에서 ID로 다시 찾는다.
    for asset in template.asset_classes {
        ops::upsert_asset_class_in_txn(txn, asset).await?;
    }
    ops::upsert_sectors_in_txn(txn, template.sectors).await?;
    ops::upsert_sector_groups_in_txn(txn, template.sector_groups).await?;
    if !input.include_notes {
        template.settings.notes = None;
        template.settings.strategy_revised_at = None;
    }
    if input.revision != EXAMPLE {
        ops::update_settings_in_txn(txn, template.settings).await?;
    }

    let mut result = CopyResult { stocks_copied: 0, stocks_skipped: 0, warnings: ops::target_sum_warnings(txn).await? };
    if input.include_stocks && !template.stocks.is_empty() {
        let (combined, _) = family::combined_in_txn(txn).await?;
        let held: std::collections::HashSet<_> =
            summary::stock_views(&combined).into_iter().filter(|s| s.held).map(|s| s.id).collect();
        let mut items = Vec::new();
        for s in template.stocks {
            let Some(stock) = combined
                .stocks
                .iter()
                .find(|stock| held.contains(&stock.id) && family::same_stock(stock, s.symbol.as_deref(), &s.name))
            else {
                result.stocks_skipped += 1;
                continue;
            };
            items.push(StockAllocationInput {
                id: stock.id,
                asset_class: s.asset_class,
                sector: None,
                sector_allocations: Some(Some(s.sector_allocations)),
                target_weight: Some(s.target_weight),
                sector_change_reason: Some("가족이 공유한 투자 전략 복사".into()),
            });
        }
        if !items.is_empty() {
            let changes = ops::update_combined_allocations_in_txn(txn, &combined, items).await?;
            result.stocks_copied = changes.ids.len();
            result.warnings.extend(changes.warnings);
        }
    }
    Ok(result)
}

#[post("/strategy/copy", format = "json", data = "<input>")]
async fn copy(scope: Scope, input: Json<CopyRequest>) -> Result<Json<CopyResult>, HttpError> {
    let txn = scope.inner().begin_write().await.map_err(internal)?;
    let source = if input.revision == EXAMPLE {
        example()
    } else {
        published(&txn)
            .await
            .map_err(internal)?
            .into_iter()
            .find(|p| !p.mine && p.revision == input.revision)
            .ok_or((Status::Conflict, "공유 전략이 변경되었거나 종료되었습니다. 목록을 다시 확인하세요".into()))?
    };
    let result = apply(&txn, source.strategy, &input)
        .await
        .map_err(|error| (Status::BadRequest, format!("복사할 수 없습니다. {error:#}")))?;
    txn.commit().await.map_err(internal)?;
    Ok(Json(result))
}

pub fn routes() -> Vec<Route> {
    routes![templates, share, unshare, copy]
}
