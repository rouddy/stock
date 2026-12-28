//! 이름 유사도는 관심종목 추가 전에 검토할 후보만 제시한다. 매칭이나 합산 근거로 쓰지 않는다.
use crate::{
    model::{self, EQUITY, Portfolio},
    portfolio_db::PortfolioDb,
};
use sea_orm::DatabaseTransaction;

fn normalized(text: &str) -> Vec<char> {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase())
        .collect()
}

fn similar(a: &[char], b: &[char]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if short.is_empty() {
        return false;
    }
    if short == long {
        return true;
    }
    if short.len() < 3
        || short.iter().any(char::is_ascii_digit)
        || long.iter().any(char::is_ascii_digit)
    {
        return false;
    }
    if long.starts_with(short) {
        return true;
    }
    if short.len() < 4 || long.len() > short.len() + 1 {
        return false;
    }
    let mismatch = short
        .iter()
        .zip(long)
        .position(|(x, y)| x != y)
        .unwrap_or(short.len());
    let next = mismatch + usize::from(short.len() == long.len());
    short[next..] == long[mismatch + 1..]
}

pub fn unresolved(p: &Portfolio, name: &str) -> Vec<i64> {
    let name = normalized(name);
    let mut ids: Vec<_> = p
        .stocks
        .iter()
        .filter(|s| {
            s.id > 0
                && !s.family_only
                && s.asset_class == EQUITY
                && s.symbol.is_none()
                && s.parent_id.is_none()
                && similar(&normalized(&s.name), &name)
                && p.holdings
                    .iter()
                    .any(|h| h.stock_id == s.id && model::has_balance(h.quantity, h.market_value))
        })
        .map(|s| s.id)
        .collect();
    ids.sort_unstable();
    ids
}

pub async fn ensure_reviewed(
    txn: &PortfolioDb<DatabaseTransaction>,
    name: &str,
    reviewed: &[i64],
) -> anyhow::Result<()> {
    let p = model::load_portfolio(txn).await?;
    if unresolved(&p, name) != reviewed {
        return Err(crate::stock_listings::ListingConflict(
            "비슷한 이름의 미확인 보유 주식이 있습니다. 새로고침한 뒤 원본을 먼저 확인하세요"
                .into(),
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn s10_only_suggest_similar_names_and_keep_numbered_products_separate() {
        let check = |a, b| similar(&normalized(a), &normalized(b));
        assert!(check("코히어런트", "코히런트"));
        assert!(check("마벨 테크놀로지 그룹", "마벨 테크놀로지"));
        assert!(check("KODEX 글로벌로봇(합성)", "kodex글로벌로봇 합성"));
        assert!(!check("기업9", "기업12"));
        assert!(!check("원화", "원화예수금"));
    }
}
