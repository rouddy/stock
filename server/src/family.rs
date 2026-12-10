//! 개인 원장을 선택하고 부모의 전략으로 가족 보유분을 집계한다.
use crate::{
    auth::{User, internal, sql},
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
use sea_orm::{ConnectionTrait, DatabaseConnection};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

pub const UNASSIGNED: &str = ":unassigned";

pub struct Store {
    pub db: PortfolioDb,
    pub kb: Kb,
    pub sync: Arc<Mutex<()>>,
    pub broker_dir: PathBuf,
    pub quote_session: Mutex<Option<crate::integrations::QuoteSession>>,
}

impl Store {
    pub(crate) fn new(db: PortfolioDb, path: &std::path::Path) -> Self {
        let mut directory = path.as_os_str().to_owned();
        directory.push(".brokers");
        Self { db, kb: Kb::new(path), sync: Arc::default(), broker_dir: directory.into(), quote_session: Mutex::default() }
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

    pub async fn schedule_integrations(&self) -> Result<()> {
        crate::integrations::start(self.default.clone(), true).await?;
        let db = &self.default.db.conn;
        let users = db.query_all_raw(sql(db,
            "SELECT u.*, p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id
             JOIN integration_schedule s ON s.portfolio_id=p.id WHERE p.id<>0 ORDER BY p.id", []
        )).await?;
        for row in users {
            let user = User::from_row(row)?;
            if let Err(e) = crate::integrations::start(self.open(&user).await, true).await {
                eprintln!("[연동] 개인 원장 자동 조회 확인 실패: {e}");
            }
        }
        Ok(())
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

pub async fn members(db: &DatabaseConnection, parent: i64) -> Result<Vec<User>> {
    db.query_all_raw(sql(db,
        "SELECT u.*, p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id
         WHERE u.id=? OR u.parent_id=? ORDER BY u.parent_id IS NOT NULL,u.id",
        [parent.into(), parent.into()],
    ))
    .await?
    .into_iter()
    .map(User::from_row)
    .collect()
}

pub struct Scope<'r> {
    pub store: Arc<Store>,
    stores: &'r Portfolios,
    root: User,
    children: Vec<User>,
    editable: bool,
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for Scope<'r> {
    type Error = String;
    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let user = match req.guard::<User>().await {
            Outcome::Success(user) => user,
            Outcome::Error(e) => return Outcome::Error(e),
            Outcome::Forward(s) => return Outcome::Forward(s),
        };
        let personal = match req.headers().get_one("X-Portfolio-View") {
            None => user.parent_id.is_some(),
            Some("combined") => false,
            Some("personal") if user.parent_id.is_some() => true,
            Some("personal") => {
                return Outcome::Error((Status::Forbidden, "부모 계정은 통합 화면을 사용합니다".into()));
            }
            Some(_) => return Outcome::Error((Status::BadRequest, "알 수 없는 화면입니다".into())),
        };
        let stores = req.rocket().state::<Portfolios>().unwrap();
        let db = req.rocket().state::<DatabaseConnection>().unwrap();
        let editable = personal || user.parent_id.is_none();
        let result: Result<Self> = async {
            let (root, children) = if personal {
                (user, Vec::new())
            } else {
                let mut family = members(db, user.parent_id.unwrap_or(user.id)).await?.into_iter();
                (family.next().context("가족 계정이 없습니다")?, family.collect())
            };
            Ok(Self {
                store: stores.open(&root).await,
                stores,
                root,
                children,
                editable,
            })
        }
        .await;
        match result {
            Ok(s) => Outcome::Success(s),
            Err(e) => Outcome::Error(internal(e)),
        }
    }
}

/// 쓰기 라우트는 개인 원장 또는 부모 자신의 통합 전략만 수정한다.
pub struct Editable<'r>(pub Scope<'r>);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for Editable<'r> {
    type Error = String;
    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        match req.guard::<Scope>().await {
            Outcome::Success(s) if s.editable => Outcome::Success(Self(s)),
            Outcome::Success(_) => {
                Outcome::Error((Status::Forbidden, "통합 전략은 부모 계정에서 수정할 수 있습니다".into()))
            }
            Outcome::Error(e) => Outcome::Error(e),
            Outcome::Forward(s) => Outcome::Forward(s),
        }
    }
}

impl Editable<'_> {
    pub fn inner(&self) -> &PortfolioDb {
        &self.0.store.db
    }
}

async fn snapshot(db: &PortfolioDb) -> Result<Portfolio> {
    let txn = db.begin().await?;
    let p = model::load_portfolio(&txn).await?;
    txn.commit().await?;
    Ok(p)
}

impl Scope<'_> {
    pub async fn portfolio(&self) -> Result<Portfolio> {
        let mut combined = snapshot(&self.store.db).await?;
        if !self.children.is_empty() {
            for account in &mut combined.accounts {
                account.portfolio_owner = Some(self.root.email.clone());
            }
            for h in &mut combined.holdings {
                h.owner = owner(&self.root, &h.owner);
            }
        }
        for child in &self.children {
            let store = self.stores.open(child).await;
            append_member(&mut combined, child, snapshot(&store.db).await?)?;
        }
        Ok(combined)
    }
}

fn owner(user: &User, label: &str) -> String {
    if label == "가족" || label.is_empty() || label == user.email {
        user.email.clone()
    } else {
        format!("{} · {label}", user.email)
    }
}

// 개인 원장의 양수 ID와 구분하며 브라우저에서도 정밀도를 유지한다.
fn member_id(member: i64, local: i64) -> Result<i64> {
    ensure!(
        (1..(1 << 21)).contains(&member) && (1..(1i64 << 32)).contains(&local),
        "통합 ID 범위 초과"
    );
    Ok(-((member << 32) | local))
}

pub fn same_stock(a: &Stock, b: &Stock) -> bool {
    match (&a.symbol, &b.symbol) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        (None, None) => a.name.eq_ignore_ascii_case(&b.name),
        _ => false,
    }
}

fn append_member(combined: &mut Portfolio, user: &User, personal: Portfolio) -> Result<()> {
    for mut account in personal.accounts.iter().cloned() {
        account.id = member_id(user.id, account.id)?;
        account.portfolio_owner = Some(user.email.clone());
        combined.accounts.push(account);
    }
    let mut ids = HashMap::new();
    for mut h in personal.holdings.iter().cloned() {
        let stock = personal.stock(h.stock_id).context("보유 종목을 찾을 수 없습니다")?;
        let id = if let Some(&id) = ids.get(&stock.id) {
            id
        } else if let Some(existing) = combined.stocks.iter().find(|s| same_stock(s, stock)) {
            existing.id
        } else {
            let mut s = stock.clone();
            s.id = member_id(user.id, s.id)?;
            s.target_weight = None;
            s.note = None;
            s.strategy_tags.clear();
            s.exposures.clear();
            if combined.asset_class(&s.asset_class).is_none() {
                if combined.asset_class(UNASSIGNED).is_none() {
                    combined.asset_classes.push(AssetClass {
                        code: UNASSIGNED.into(),
                        name: "통합 미분류".into(),
                        target_weight: 0.0,
                        tolerance_pp: None,
                        sort_order: i64::MAX,
                    });
                }
                s.asset_class = UNASSIGNED.into();
            }
            s.sector_id = s
                .sector_id
                .and_then(|id| personal.sector(id))
                .and_then(|sec| combined.sectors.iter().find(|x| x.name.eq_ignore_ascii_case(&sec.name)))
                .map(|s| s.id);
            let id = s.id;
            combined.stocks.push(s);
            id
        };
        ids.insert(stock.id, id);
        h.id = member_id(user.id, h.id)?;
        h.stock_id = id;
        h.account_id = h.account_id.map(|id| member_id(user.id, id)).transpose()?;
        h.owner = owner(user, &h.owner);
        h.member_fx = personal.fx(&h.currency);
        combined.holdings.push(h);
    }
    Ok(())
}
