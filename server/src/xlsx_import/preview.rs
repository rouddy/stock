//! 미리보기와 확정은 같은 트랜잭션 로직을 실행한다. 임시로 발급된 DB 전역 ID는 비교하지 않는다.
use super::*;
use crate::entity::stock_mapping;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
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
    fingerprint(&(db.id, data, rates, portfolio, mappings))
}

pub(super) fn fingerprint(input: &impl Serialize) -> Result<String> {
    let digest = ring::digest::digest(&ring::digest::SHA256, &serde_json::to_vec(input)?);
    Ok(URL_SAFE_NO_PAD.encode(digest.as_ref()))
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

pub(super) fn duplicates(changes: &mut [Change], warnings: &mut Vec<String>, account: &str) {
    let mut counts = BTreeMap::new();
    for row in changes.iter().filter(|r| r.action != "delete") {
        *counts
            .entry((row.stock_id, row.currency.clone()))
            .or_insert(0) += 1;
    }
    for row in changes.iter_mut().filter(|r| r.action != "delete") {
        let count = counts[&(row.stock_id, row.currency.clone())];
        if count > 1 {
            row.duplicate = true;
        }
    }
    for ((id, currency), count) in counts.into_iter().filter(|(_, n)| *n > 1) {
        if let Some(row) = changes
            .iter()
            .find(|row| row.stock_id == id && row.currency == currency)
        {
            warnings.push(format!("{account} · {} ({currency}) 잔고가 {count}행입니다. 모두 합산되므로 중복 여부를 확인하세요.", row.name));
        }
    }
}
