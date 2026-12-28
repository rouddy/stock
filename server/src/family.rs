//! 로그인한 사용자의 원장으로 전략과 편집 대상을 고정하고, 가족 보기에서만 공유 잔고를 합산한다.
use crate::{
    auth::{User, sql},
    entity::{account, fx_rate, holding},
    db::DatabaseTarget,
    kb::Kb,
    model::{self, AssetClass, Portfolio, Stock},
    portfolio_db::{DEFAULT_PORTFOLIO_ID, PortfolioDb},
};
use anyhow::{Context, Result, ensure};
use rocket::{
    Request,
    http::Status,
    request::{self, FromRequest, Outcome},
};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

pub const UNASSIGNED: &str = ":unassigned";

pub struct Store {
    pub db: PortfolioDb,
    pub kb: Kb,
    pub(crate) kis: crate::integrations::KisApi,
    pub(crate) kiwoom: crate::integrations::KiwoomApi,
    pub sync: Arc<Mutex<()>>,
}

impl Store {
    pub(crate) fn new(db: PortfolioDb, path: &std::path::Path) -> Self {
        Self {
            db,
            kb: Kb::new(path),
            kis: crate::integrations::KisApi::new(),
            kiwoom: crate::integrations::KiwoomApi::new(),
            sync: Arc::default(),
        }
    }
}

#[derive(Clone)]
pub struct Portfolios {
    default: Arc<Store>,
    target: DatabaseTarget,
    mysql_key_dir: PathBuf,
    cache: Arc<Mutex<HashMap<i64, Arc<Store>>>>,
}

impl Portfolios {
    pub fn new(db: DatabaseConnection, config: &crate::web::AppConfig) -> Self {
        let path = config.database_path.key_anchor(&config.mysql_key_dir);
        Self {
            default: Arc::new(Store::new(PortfolioDb::default_portfolio(db), &path)),
            target: config.database_path.clone(),
            mysql_key_dir: config.mysql_key_dir.clone(),
            cache: Arc::default(),
        }
    }

    pub(crate) async fn integration_stores(&self) -> Result<Vec<Arc<Store>>> {
        let db = &self.default.db.conn;
        let users = db.query_all_raw(sql(db,
            "SELECT u.*, p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id
             JOIN integration_schedule s ON s.portfolio_id=p.id WHERE p.id<>0 ORDER BY p.id", []
        )).await?;
        let mut stores = vec![self.default.clone()];
        for row in users {
            let user = User::from_row(row)?;
            stores.push(self.open(&user).await);
        }
        Ok(stores)
    }

    pub async fn open(&self, user: &User) -> Arc<Store> {
        if user.portfolio_id == DEFAULT_PORTFOLIO_ID {
            return self.default.clone();
        }
        let mut cache = self.cache.lock().await;
        if let Some(store) = cache.get(&user.portfolio_id) {
            return store.clone();
        }
        let path = self.target.member_key_anchor(&self.mysql_key_dir, &user.portfolio_key);
        let db = PortfolioDb::new(self.default.db.conn.clone(), user.portfolio_id);
        let store = Arc::new(Store::new(db, &path));
        if cache.len() >= 32 {
            cache.retain(|_, store| Arc::strong_count(store) > 1);
        }
        cache.insert(user.portfolio_id, store.clone());
        store
    }
}

/// CLI requests are local. With no explicit email they keep using the default portfolio.
pub async fn open_cli(config: &crate::web::AppConfig, db: DatabaseConnection, email: Option<&str>) -> Result<Store> {
    let target = &config.database_path;
    let dir = &config.mysql_key_dir;
    let (id, key_path) = if let Some(email) = email {
        let email = email.trim().to_ascii_lowercase();
        let row = db.query_one_raw(sql(&db,
            "SELECT p.id, u.portfolio_key FROM portfolios p JOIN users u ON u.id=p.user_id WHERE u.email=?",
            [email.into()],
        )).await?.context("해당 이메일의 원장이 없습니다")?;
        let id = row.try_get("", "id")?;
        let key: String = row.try_get("", "portfolio_key")?;
        let path = if id == DEFAULT_PORTFOLIO_ID { target.key_anchor(dir) } else { target.member_key_anchor(dir, &key) };
        (id, path)
    } else {
        (DEFAULT_PORTFOLIO_ID, target.key_anchor(dir))
    };
    Ok(Store::new(PortfolioDb::new(db, id), &key_path))
}

/// 현재 소속과 구성원을 같은 쿼리로 판정한다. 클라이언트가 가족 ID를 지정할 수 없다.
pub async fn members<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<User>> {
    db.conn.query_all_raw(db.statement(
        "SELECT u.*, p.id AS portfolio_id FROM portfolios mine JOIN users me ON me.id=mine.user_id
         JOIN users u ON u.id=COALESCE(me.parent_id,me.id) OR u.parent_id=COALESCE(me.parent_id,me.id)
         JOIN portfolios p ON p.user_id=u.id WHERE mine.id=? ORDER BY u.parent_id IS NOT NULL,u.id",
    ))
    .await?
    .into_iter()
    .map(User::from_row)
    .collect()
}

/// 화면 선택은 읽어 올 잔고에만 영향을 준다. 쓰기, API 키, 전략·변경 이력은 항상 본인 원장이다.
pub struct Scope {
    pub store: Arc<Store>,
    pub combined: bool,
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for Scope {
    type Error = String;
    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let user = match req.guard::<User>().await {
            Outcome::Success(user) => user,
            Outcome::Error(e) => return Outcome::Error(e),
            Outcome::Forward(s) => return Outcome::Forward(s),
        };
        let combined = match req.headers().get_one("X-Portfolio-View") {
            None | Some("personal") => false,
            Some("combined") => true,
            Some(_) => return Outcome::Error((Status::BadRequest, "알 수 없는 화면입니다".into())),
        };
        let stores = req.rocket().state::<Portfolios>().unwrap();
        Outcome::Success(Self { store: stores.open(&user).await, combined })
    }
}

impl Scope {
    pub fn inner(&self) -> &PortfolioDb {
        &self.store.db
    }

    pub async fn portfolio(&self) -> Result<Portfolio> {
        if self.combined {
            Ok(snapshot(self.inner()).await?.0)
        } else {
            model::load_snapshot(self.inner()).await
        }
    }
}

/// 웹과 MCP가 같은 시점의 구성원·잔고·환율을 사용한다.
pub async fn snapshot(db: &PortfolioDb) -> Result<(Portfolio, usize)> {
    let txn = db.begin().await?;
    let result = combined_in_txn(&txn).await?;
    txn.commit().await?;
    Ok(result)
}

pub async fn combined_in_txn(db: &PortfolioDb<DatabaseTransaction>) -> Result<(Portfolio, usize)> {
    let family = members(db).await?;
    let me = family.iter().find(|u| u.portfolio_id == db.id).context("사용자와 연결된 원장이 필요합니다")?;
    if family.len() == 1 {
        return Ok((model::load_portfolio(db).await?, 1));
    }
    let mut combined = model::load_raw_portfolio(db).await?;
    combined.holdings.retain(crate::summary::holding_is_nonzero);
    for account in &mut combined.accounts {
        account.portfolio_owner = Some(me.email.clone());
    }
    for h in &mut combined.holdings {
        h.owner = owner(me, &h.owner);
    }
    let classifications: HashMap<i64,i64> = db.conn.query_all_raw(db.statement(
        "SELECT f.member_stock_id,f.stock_id FROM portfolio_family_stock_links f
         JOIN portfolio_stocks s ON f.portfolio_id=s.portfolio_id AND f.stock_id=s.id
         WHERE f.portfolio_id=? AND s.family_only AND s.stock_master_id IS NULL"))
        .await?.into_iter().map(|r| Ok((r.try_get("","member_stock_id")?,r.try_get("","stock_id")?)))
        .collect::<Result<_,sea_orm::DbErr>>()?;
    for other in family.iter().filter(|u| u.id != me.id) {
        append_member(&mut combined, other, &db.conn, &classifications).await?;
    }
    combined.resolve_stocks();
    // 매도·탈퇴 후에도 내 분류는 남기되 보유분이 없으면 목표와 알림에 포함하지 않는다.
    combined.stocks.retain(|s| !s.family_only || combined.holdings.iter().any(|h| h.stock_id == s.id));
    Ok((combined, family.len()))
}

fn owner(user: &User, label: &str) -> String {
    if label == "가족" || label.is_empty() || label == user.email {
        user.email.clone()
    } else {
        format!("{} · {label}", user.email)
    }
}

// 개인 원장의 양수 ID와 구분하며 브라우저에서도 정밀도를 유지한다.
pub(crate) fn member_id(member: i64, local: i64) -> Result<i64> {
    ensure!(
        (1..(1 << 21)).contains(&member) && (1..(1i64 << 32)).contains(&local),
        "통합 ID 범위 초과"
    );
    Ok(-((member << 32) | local))
}

pub fn same_stock(a: &Stock, symbol: Option<&str>, name: &str) -> bool {
    match (&a.symbol, symbol) {
        (Some(x), Some(y)) => crate::research::canonical_symbol(x) == crate::research::canonical_symbol(y),
        (None, None) => a.name.eq_ignore_ascii_case(name),
        _ => false,
    }
}

/// 다른 원장에서 분류·목표·이력·메모를 가져오지 않는다. 종목 식별과 환산에 필요한 열만 읽는다.
async fn append_member(combined: &mut Portfolio, user: &User, conn: &DatabaseTransaction, classifications:&HashMap<i64,i64>) -> Result<()> {
    let accounts = account::Entity::find().filter(account::Column::PortfolioId.eq(user.portfolio_id))
        .order_by_asc(account::Column::Id).all(conn).await?;
    for row in accounts {
        let mut account = model::Account::try_from(row)?;
        account.id = member_id(user.id, account.id)?;
        account.portfolio_owner = Some(user.email.clone());
        combined.accounts.push(account);
    }
    let rates: HashMap<String, f64> = fx_rate::Entity::find()
        .filter(fx_rate::Column::PortfolioId.eq(user.portfolio_id))
        .all(conn).await?.into_iter().map(|f| (f.currency, f.rate)).collect();
    let stocks = crate::stock_catalog::identities(conn, user.portfolio_id).await?
        .into_iter().map(|s| (s.id, (s.display_name.unwrap_or(s.name), s.symbol, s.asset_class, s.parent_id)))
        .collect::<HashMap<_, _>>();
    let holdings = holding::Entity::find().filter(holding::Column::PortfolioId.eq(user.portfolio_id))
        .order_by_asc(holding::Column::Id).all(conn).await?;
    let mut ids = HashMap::new();
    for row in holdings {
        let mut h = model::Holding::from(row);
        // 잔고가 0인 과거 행을 가족의 미보유 관심 종목으로 노출하지 않는다.
        if !crate::summary::holding_is_nonzero(&h) {
            continue;
        }
        if let Some((_, _, _, Some(parent))) = stocks.get(&h.stock_id) {
            h.stock_id = *parent;
        }
        let id = if let Some(&id) = ids.get(&h.stock_id) {
            id
        } else {
            let (name, symbol, class, _) = stocks.get(&h.stock_id).context("보유 종목을 찾을 수 없습니다")?;
            let mut s = Stock {
                family_only: true,
                id: member_id(user.id, h.stock_id)?,
                name: name.clone(),
                symbol: symbol.clone(),
                parent_id: None,
                display_name: None,
                asset_class: class.clone(),
                sector_weights: Default::default(),
                target_weight: None,
                note: None,
                strategy_tags: Vec::new(),
                exposures: Vec::new(),
                updated_at: h.updated_at.clone(),
            };
            let existing = if s.symbol.is_none() && class == model::EQUITY {
                classifications.get(&s.id).and_then(|id| combined.stock(*id))
            } else {
                combined.stocks.iter().find(|x| (s.symbol.is_some() || x.asset_class==s.asset_class)
                    && same_stock(x, s.symbol.as_deref(), &s.name))
            };
            let id = if let Some(existing) = existing {
                existing.id
            } else {
                if combined.asset_class(class).is_none() {
                    if combined.asset_class(UNASSIGNED).is_none() {
                        combined.asset_classes.push(AssetClass {
                            code: UNASSIGNED.into(),
                            name: "미분류 자산".into(),
                            target_weight: 0.0,
                            tolerance_pp: None,
                            sort_order: i64::MAX,
                        });
                    }
                    s.asset_class = UNASSIGNED.into();
                }
                let id = s.id;
                combined.stocks.push(s);
                id
            };
            ids.insert(h.stock_id, id);
            id
        };
        h.id = member_id(user.id, h.id)?;
        h.stock_id = id;
        h.account_id = h.account_id.map(|id| member_id(user.id, id)).transpose()?;
        h.owner = owner(user, &h.owner);
        h.member_fx = Some(*rates.get(&h.currency).context("가족 계좌의 환율이 없습니다")?);
        combined.holdings.push(h);
    }
    Ok(())
}
