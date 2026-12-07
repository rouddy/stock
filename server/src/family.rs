//! 개인 원장을 선택하고 부모의 전략으로 가족 보유분을 집계한다.
use crate::{
    auth::{User, internal, sql},
    db,
    kb::Kb,
    model::{self, AssetClass, Portfolio, Stock},
};
use anyhow::{Context, Result, ensure};
use rocket::{
    Request,
    http::Status,
    request::{self, FromRequest, Outcome},
};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

pub const UNASSIGNED: &str = ":unassigned";

pub struct Store {
    pub db: DatabaseConnection,
    pub kb: Kb,
}

pub struct Portfolios {
    legacy: Arc<Store>,
    target: db::DatabaseTarget,
    directory: PathBuf,
    cache: Mutex<HashMap<String, Arc<Store>>>,
}

impl Portfolios {
    pub fn new(db: DatabaseConnection, config: &crate::web::AppConfig) -> Self {
        let path = config.database_path.key_anchor(&config.mysql_key_dir);
        let mut directory = path.as_os_str().to_owned();
        directory.push(".members");
        Self {
            legacy: Arc::new(Store { db, kb: Kb::new(&path) }),
            target: config.database_path.clone(),
            directory: directory.into(),
            cache: Mutex::default(),
        }
    }

    pub async fn open(&self, user: &User) -> Result<Arc<Store>> {
        if user.legacy {
            return Ok(self.legacy.clone());
        }
        let mut cache = self.cache.lock().await;
        if let Some(store) = cache.get(&user.portfolio_key) {
            return Ok(store.clone());
        }
        let path = self.directory.join(format!("{}.db", user.portfolio_key));
        let db = self.target.connect_member(&user.portfolio_key, &path).await?;
        let store = Arc::new(Store { db, kb: Kb::new(&path) });
        if cache.len() >= 32 {
            cache.retain(|_, store| Arc::strong_count(store) > 1);
        }
        cache.insert(user.portfolio_key.clone(), store.clone());
        Ok(store)
    }
}

pub async fn members(db: &DatabaseConnection, parent: i64) -> Result<Vec<User>> {
    db.query_all_raw(sql(db,
        "SELECT * FROM users WHERE id=? OR parent_id=? ORDER BY parent_id IS NOT NULL,id",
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
                store: stores.open(&root).await?,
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
    pub fn inner(&self) -> &DatabaseConnection {
        &self.0.store.db
    }
}

async fn snapshot(db: &DatabaseConnection) -> Result<Portfolio> {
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
            let store = self.stores.open(child).await?;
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
