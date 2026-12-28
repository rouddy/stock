//! 계좌와 통화별로 원본을 찾는다. 과거 이름만으로 다른 계좌의 보유 종목을 확정하지 않는다.
use super::*;
use crate::{entity::stock_mapping, research::canonical_symbol};

pub(super) struct AccountIdentity<'a> {
    pub broker: &'a str,
    pub account: i64,
    pub api: bool,
    records: Vec<stock_mapping::Model>,
    holdings: Vec<holding::Model>,
}

#[derive(Debug)]
pub(super) struct Decision {
    pub stock: Option<i64>,
    /// 잔고 ID를 이어 쓸 수 있는 같은 계좌의 미확인 원본
    pub prior: Option<usize>,
    /// 다른 계좌가 참조하는 행을 그대로 두고 이 계좌의 잔고만 옮긴다.
    pub split: bool,
    pub evidence: &'static str,
    pub conflict: Option<String>,
}

impl Decision {
    fn found(stock: Option<i64>, evidence: &'static str) -> Self {
        Self {
            stock,
            prior: None,
            split: false,
            evidence,
            conflict: None,
        }
    }

    pub(super) fn review(
        row: &mut ParsedHolding,
        original: Option<i64>,
        cause: impl Into<String>,
    ) -> Self {
        row.symbol = None;
        Self {
            conflict: Some(cause.into()),
            ..Self::found(original, "conflict")
        }
    }
}

impl<'a> AccountIdentity<'a> {
    pub async fn load(
        db: &PortfolioDb<DatabaseTransaction>,
        broker: &'a str,
        account: i64,
        api: bool,
    ) -> Result<Self> {
        let records = stock_mapping::Entity::find()
            .filter(stock_mapping::Column::PortfolioId.eq(db.id))
            .all(&db.conn)
            .await?;
        let holdings = holding::Entity::find()
            .filter(holding::Column::PortfolioId.eq(db.id))
            .all(&db.conn)
            .await?;
        Ok(Self {
            broker,
            account,
            api,
            records,
            holdings,
        })
    }

    fn used_elsewhere(&self, stock: i64, currency: &str) -> bool {
        self.holdings.iter().any(|h| {
            h.stock_id == stock && (h.account_id != Some(self.account) || h.currency != currency)
        }) || self.records.iter().any(|m| {
            m.stock_id == stock && (m.account_id != self.account || m.currency != currency)
        })
    }

    // 새로 가져온 동명 행과 아직 계좌에 연결하지 않은 수기 원본을 구별한다.
    fn in_account(&self, stock: i64, currency: &str) -> bool {
        self.holdings.iter().any(|h| {
            h.stock_id == stock && h.account_id == Some(self.account) && h.currency == currency
        }) || self
            .records
            .iter()
            .any(|r| r.stock_id == stock && r.account_id == self.account && r.currency == currency)
    }

    pub async fn resolve(
        &self,
        db: &PortfolioDb<DatabaseTransaction>,
        h: &mut ParsedHolding,
        stocks: &[Stock],
        sectors: &[Sector],
        unique: bool,
        used: &HashSet<i64>,
    ) -> Result<Decision> {
        if h.asset_class
            .as_deref()
            .is_some_and(|class| class != EQUITY)
        {
            return Ok(Decision::found(infer_metadata(h, stocks, sectors), "asset"));
        }
        let name = h.name.trim().to_owned();
        let same_name =
            |s: &Stock| s.asset_class == EQUITY && s.name.trim().eq_ignore_ascii_case(&name);
        let local = |s: &Stock| self.in_account(s.id, &h.currency);
        let unbound = |s: &Stock| !local(s) && !self.used_elsewhere(s.id, &h.currency);
        let source = stocks
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                same_name(s)
                    && s.symbol.is_none()
                    && s.parent_id.is_none()
                    && !s.family_only
                    && !used.contains(&s.id)
                    && (local(s) || unbound(s))
            })
            .min_by_key(|(_, s)| !local(s))
            .map(|(i, _)| i);
        let unresolved = source.map(|i| stocks[i].id);
        let prior = source.filter(|i| unique && local(&stocks[*i]));
        let split = prior.is_some_and(|i| self.used_elsewhere(stocks[i].id, &h.currency));
        let records: Vec<_> = self
            .records
            .iter()
            .filter(|r| {
                r.account_id == self.account
                    && r.currency == h.currency
                    && r.raw_name.trim().eq_ignore_ascii_case(&name)
            })
            .collect();
        let confirmed: BTreeSet<_> = records
            .iter()
            .filter(|r| r.status == "confirmed")
            .filter_map(|r| {
                stocks
                    .iter()
                    .find(|s| s.id == r.stock_id && (s.symbol.is_some() || s.parent_id.is_some()))
            })
            .map(Stock::effective_id)
            .collect();
        let confirmed_id = (confirmed.len() == 1).then(|| *confirmed.first().unwrap());
        // 같은 대표에 여러 원본이 연결되어도 파일 행 순서로 잔고의 소유 원본을 바꾸지 않는다.
        let linked_source = |target| {
            let mut matches = stocks.iter().filter(|s| {
                s.parent_id == Some(target)
                    && local(s)
                    && (same_name(s)
                        || records
                            .iter()
                            .any(|r| r.stock_id == s.id && r.status == "confirmed"))
            });
            let first = matches.next()?;
            matches.next().is_none().then_some(first.id)
        };
        let manual = records
            .iter()
            .any(|r| r.status == "confirmed" && r.evidence == "manual");
        let blocked = records
            .iter()
            .any(|r| r.status == "blocked" && Some(r.stock_id) == unresolved);
        let pending = records
            .iter()
            .any(|r| r.status == "conflict" && Some(r.stock_id) == unresolved);
        let alias = if unique {
            stock_catalog::lookup(db, self.broker, &name, unresolved).await?
        } else {
            stock_catalog::Match::Missing
        };
        if let Some(code) = h.symbol.clone() {
            let key = canonical_symbol(&code);
            let target = Stock::by_symbol(stocks, &code);
            let target_id = target.map(|s| s.id);
            let same = target_id.is_some_and(|id| confirmed.contains(&id));
            if let Some(reason) = crate::stock_listings::conflict(
                &db.conn,
                &code,
                stock_catalog::exchange_hint(&code),
                !self.api && !(manual && same),
            )
            .await?
            {
                return Ok(Decision::review(h, unresolved, reason));
            }
            if !self.api {
                if !key
                    .split('.')
                    .all(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphanumeric()))
                    || key.len() > 32
                {
                    return Ok(Decision::review(
                        h,
                        unresolved,
                        format!("종목코드 {code} 형식을 확인하세요"),
                    ));
                }
                if unique && !same && !confirmed.is_empty() {
                    return Ok(Decision::review(
                        h,
                        unresolved,
                        format!("파일 코드 {code}와 이 계좌의 이전 확인 기록이 다릅니다"),
                    ));
                }
                if !same
                    && let stock_catalog::Match::Unique(ref known) = alias
                    && canonical_symbol(known) != key
                {
                    return Ok(Decision::review(
                        h,
                        unresolved,
                        format!("파일 코드 {code}와 별칭의 티커 {known}이 다릅니다"),
                    ));
                }
            }
            if target.is_none()
                && stocks.iter().any(|s| {
                    s.symbol
                        .as_deref()
                        .is_some_and(|t| canonical_symbol(t) == key)
                })
            {
                return Ok(Decision::review(
                    h,
                    unresolved,
                    format!("{code}에 해당하는 원장 종목이 여러 개입니다"),
                ));
            }
            let linked = target_id.and_then(linked_source);
            let id = infer_metadata(h, stocks, sectors);
            return Ok(Decision {
                prior,
                split,
                ..Decision::found(
                    linked.or(id),
                    if self.api { "broker_code" } else { "file_code" },
                )
            });
        }
        if !unique {
            return Ok(Decision::review(
                h,
                unresolved,
                "한 계좌에 같은 이름이 여러 번 나옵니다. 각 행의 티커를 확인하세요",
            ));
        }
        if blocked {
            return Ok(Decision::found(unresolved, "unlink"));
        }
        if pending {
            return Ok(Decision::review(
                h,
                unresolved,
                "이전에 충돌한 원본입니다. 종목 관리에서 확인하세요",
            ));
        }
        if confirmed.len() > 1 {
            return Ok(Decision::review(
                h,
                unresolved,
                "계좌에 이 이름으로 확인한 티커가 여러 개입니다",
            ));
        }
        if let Some(id) = confirmed_id {
            if !manual
                && let stock_catalog::Match::Unique(ref code) = alias
                && Stock::by_symbol(stocks, code).map(|s| s.id) != Some(id)
            {
                return Ok(Decision::review(
                    h,
                    unresolved,
                    "이 계좌의 확인 기록과 현재 별칭이 다릅니다",
                ));
            }
            return Ok(Decision::found(
                Some(linked_source(id).unwrap_or(id)),
                if manual { "manual" } else { "account" },
            ));
        }
        // 원장 관리에서 직접 연결한 계좌 없는 원본은 첫 동기화에서도 인식한다.
        if let Some(linked) = stocks
            .iter()
            .find(|s| same_name(s) && s.parent_id.is_some() && (local(s) || unbound(s)))
        {
            return Ok(Decision::found(Some(linked.id), "manual"));
        }
        let named: Vec<_> = stocks
            .iter()
            .filter(|s| same_name(s) && s.symbol.is_some())
            .collect();
        match alias {
            stock_catalog::Match::Ambiguous => {
                return Ok(Decision::review(
                    h,
                    unresolved,
                    "같은 별칭에 여러 티커가 있습니다",
                ));
            }
            stock_catalog::Match::Unique(symbol) => {
                if let Some(reason) =
                    crate::stock_listings::automatic_conflict(&db.conn, &symbol, &h.currency)
                        .await?
                {
                    return Ok(Decision::review(h, unresolved, reason));
                }
                let target = Stock::by_symbol(stocks, &symbol);
                if let (Some(id), Some(_)) = (unresolved, target) {
                    // 원본과 대표에 서로 다른 전략이 있을 수 있다.
                    return Ok(Decision::found(Some(id), "needs_link"));
                }
                if named.iter().any(|s| Some(s.id) != target.map(|t| t.id)) {
                    return Ok(Decision::review(
                        h,
                        unresolved,
                        "원장의 동명 종목과 별칭이 일치하지 않습니다",
                    ));
                }
                if unresolved.is_none() || prior.is_some() {
                    h.symbol = Some(symbol);
                    return Ok(Decision {
                        prior,
                        split,
                        ..Decision::found(infer_metadata(h, stocks, sectors), "alias")
                    });
                }
            }
            stock_catalog::Match::Missing => {}
        }
        if let Some(id) = unresolved {
            return Ok(Decision::found(Some(id), "original"));
        }
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "알파벳" | "구글" | "alphabet" | "google"
        ) {
            return Ok(Decision::review(
                h,
                None,
                "주식 종류(A주·C주)가 없습니다. 티커를 확인하세요",
            ));
        }
        if !named.is_empty() {
            if let [only] = named.as_slice() {
                if local(only) || unbound(only) {
                    return Ok(Decision::found(Some(only.id), "name"));
                }
                // 계좌가 달라도 고유 티커를 주는 사전 규칙과 원장이 일치하면 같은 종목이다.
                let mut inferred = h.clone();
                infer_metadata(&mut inferred, &[], sectors);
                if let Some(code) = &inferred.symbol
                    && Stock::by_symbol(stocks, code).is_some_and(|s| s.id == only.id)
                {
                    return Ok(Decision::found(Some(only.id), "rule"));
                }
            }
            return Ok(Decision::review(
                h,
                None,
                "다른 계좌 또는 다른 주식과 이름이 같습니다",
            ));
        }
        if stocks.iter().any(same_name) {
            // 다른 계좌에서만 관측한 미확인 원본을 재사용하지 않는다.
            return Ok(Decision::found(None, "unresolved"));
        }
        let id = infer_metadata(h, stocks, sectors);
        let evidence = if id.is_some() || h.symbol.is_some() {
            "rule"
        } else {
            "unresolved"
        };
        Ok(Decision::found(id, evidence))
    }
}
