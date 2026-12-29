//! 미리보기와 확정은 같은 트랜잭션 로직을 실행한다. 임시로 발급된 DB 전역 ID는 비교하지 않는다.
use super::*;
use crate::entity::stock_mapping;
use sea_orm::QueryOrder;

#[derive(Debug)]
pub struct StalePreview;

impl fmt::Display for StalePreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "잔고, 종목 연결 또는 파일 내용이 바뀌었습니다. 미리보기를 다시 확인하세요."
        )
    }
}
impl std::error::Error for StalePreview {}

pub(super) async fn revision(
    db: &PortfolioDb<DatabaseTransaction>,
    data: &[ParsedAccountData],
    rates: Option<&BTreeMap<String, f64>>,
) -> Result<String> {
    let portfolio = model::load_raw_portfolio(db).await?;
    let mappings = stock_mapping::Entity::find()
        .filter(stock_mapping::Column::PortfolioId.eq(db.id))
        .order_by_asc(stock_mapping::Column::Id)
        .all(&db.conn)
        .await?;
    model::fingerprint(&(db.id, data, rates, portfolio, mappings))
}

#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub action: &'static str,
    pub name: String,
    pub file_symbol: Option<String>,
    pub matched_name: Option<String>,
    pub symbol: Option<String>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub market_value: f64,
    pub previous_quantity: Option<f64>,
    pub previous_value: Option<f64>,
    pub reason: &'static str,
    pub conflict: Option<String>,
    pub duplicate: bool,
    pub stock_id: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateGroup {
    pub stock_id: i64,
    pub name: String,
    pub symbol: Option<String>,
    pub currency: String,
    pub rows: usize,
    pub quantity: Option<f64>,
    pub market_value: f64,
}

/// 삭제 예정 행은 제외한다. 한 행이라도 수량이 없으면 일부만 더한 값을 총수량으로 보이지 않는다.
pub(super) fn duplicates(
    changes: &mut [Change],
    warnings: &mut Vec<String>,
    account: &str,
) -> Vec<DuplicateGroup> {
    let mut groups = BTreeMap::new();
    for row in changes.iter().filter(|r| r.action != "delete") {
        let group = groups
            .entry((row.stock_id, row.currency.clone()))
            .or_insert_with(|| DuplicateGroup {
                stock_id: row.stock_id,
                name: row.matched_name.clone().unwrap_or_else(|| row.name.clone()),
                symbol: row.symbol.clone(),
                currency: row.currency.clone(),
                rows: 0,
                quantity: Some(0.),
                market_value: 0.,
            });
        group.rows += 1;
        group.quantity = group.quantity.zip(row.quantity).map(|(sum, q)| sum + q);
        group.market_value += row.market_value;
    }
    groups.retain(|_, g| g.rows > 1);
    for row in changes.iter_mut().filter(|r| r.action != "delete") {
        row.duplicate = groups.contains_key(&(row.stock_id, row.currency.clone()));
    }
    for group in groups.values() {
        warnings.push(format!(
            "{account} · {} ({}) 잔고가 {}행입니다. 모두 합산되므로 중복 여부를 확인하세요.",
            group.name, group.currency, group.rows
        ));
    }
    groups.into_values().collect()
}
