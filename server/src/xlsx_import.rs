//! 증권사별 엑셀(XLSX) 잔고 내역 자동 인식 및 임포트 모듈.
//!
//! 지원 증권사:
//! - KB증권 (외화주식, 국내주식, 외화예수금, 원화예수금, CMA 등)
//! - 메리츠증권 (Super365 등 국내/해외 종목코드, 매수금액, 평가손익)
//! - 미래에셋증권 (해외주식, 소수점주식, CMA/RP)
//! - 삼성증권 (종합, 금현물, 단기채 펀드, 예수금)
//! - 신한투자증권 (해외주식 종목코드, 환율, 매입단가, 현재가)
//! - 일반/공통 형식 (열 이름 자동 매핑)

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use calamine::{Data, Reader, Xlsx, open_workbook_auto};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, NotSet,
    QueryFilter, Set, TransactionTrait,
};
use serde::Serialize;

use crate::entity::{account, fx_rate, holding};
use crate::model::{AccountType, Holding, Sector};
use crate::ops::now;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BrokerFormat {
    Kb,
    Meritz,
    Mirae,
    Samsung,
    Shinhan,
    Generic,
}

impl BrokerFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Kb => "KB증권",
            Self::Meritz => "메리츠증권",
            Self::Mirae => "미래에셋증권",
            Self::Samsung => "삼성증권",
            Self::Shinhan => "신한투자증권",
            Self::Generic => "일반(자동인식)",
        }
    }
}

/// 파싱된 종목 1행
#[derive(Debug, Clone)]
pub struct ParsedHolding {
    pub name: String,
    pub symbol: Option<String>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub price: Option<f64>,
    pub market_value: f64,
    pub cost_basis: Option<f64>,
    pub purchase_amount: Option<f64>,
    pub unrealized_gain: Option<f64>,
    pub return_rate: Option<f64>,
    pub asset_class: Option<String>,
    pub sector_name: Option<String>,
    pub strategy_tags: Vec<String>,
}

/// 파싱된 계좌별 종목 묶음
#[derive(Debug, Clone)]
pub struct ParsedAccountData {
    pub company: String,
    pub account_number: String,
    pub account_type: AccountType,
    pub holdings: Vec<ParsedHolding>,
}

/// 계좌별 임포트 결과 요약
#[derive(Debug, Clone, Serialize)]
pub struct ImportAccountSummary {
    pub company: String,
    pub account_number: String,
    pub account_type: String,
    pub inserted: usize,
    pub updated: usize,
    pub deleted: usize,
    pub total: usize,
    pub holdings: Vec<String>,
}

/// 전체 임포트 결과
#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    pub broker_format: String,
    pub accounts: Vec<ImportAccountSummary>,
    pub warnings: Vec<String>,
}

// ───────────────────────── 셀 값 추출 헬퍼 ─────────────────────────

fn cell_str(cell: Option<&Data>) -> String {
    match cell {
        Some(Data::String(s)) => s.trim().to_string(),
        Some(Data::Float(f)) => {
            if f.fract() == 0.0 && *f >= i64::MIN as f64 && *f <= i64::MAX as f64 {
                format!("{}", *f as i64)
            } else {
                format!("{f}")
            }
        }
        Some(Data::Int(i)) => format!("{i}"),
        _ => String::new(),
    }
}

fn cell_f64(cell: Option<&Data>) -> Option<f64> {
    match cell {
        Some(Data::Float(f)) => Some(*f),
        Some(Data::Int(i)) => Some(*i as f64),
        Some(Data::String(s)) => {
            let clean = s.replace([',', '%'], "").trim().to_string();
            clean.parse::<f64>().ok()
        }
        _ => None,
    }
}

fn clean_header(s: &str) -> String {
    s.replace(['\r', '\n', ' '], "").trim().to_string()
}

// ───────────────────────── 증권사 서식 판별 ─────────────────────────

pub fn detect_format(headers: &[String]) -> BrokerFormat {
    let cleaned: Vec<String> = headers.iter().map(|h| clean_header(h)).collect();

    // 1. KB증권: "인터넷뱅킹" 열 또는 두 개 이상의 "구분" 열과 "계좌번호"
    let gubun_count = cleaned.iter().filter(|h| *h == "구분").count();
    if cleaned.iter().any(|h| h.contains("인터넷뱅킹"))
        || (gubun_count >= 2 && cleaned.iter().any(|h| h == "계좌번호"))
    {
        return BrokerFormat::Kb;
    }

    // 2. 메리츠증권: "잔고구분", "대출만기일", "종목코드", "매수금액"
    if cleaned.iter().any(|h| h == "잔고구분")
        && (cleaned.iter().any(|h| h.contains("대출만기일")) || cleaned.iter().any(|h| h.contains("질권설정일")))
        && cleaned.iter().any(|h| h == "종목코드")
    {
        return BrokerFormat::Meritz;
    }

    // 3. 미래에셋증권: "유형", "종목구분", "보유량", "주문가능"
    if cleaned.iter().any(|h| h == "유형")
        && cleaned.iter().any(|h| h == "종목구분")
        && cleaned.iter().any(|h| h == "보유량")
    {
        return BrokerFormat::Mirae;
    }

    // 4. 삼성증권: "계좌유형", "WRAP출금액" 또는 "고객거래상품명" 또는 "선물환정산금액"
    if cleaned.iter().any(|h| h == "계좌유형")
        && (cleaned.iter().any(|h| h.contains("WRAP출금액"))
            || cleaned.iter().any(|h| h.contains("고객거래상품명"))
            || cleaned.iter().any(|h| h.contains("선물환정산금액")))
    {
        return BrokerFormat::Samsung;
    }

    // 5. 신한투자증권: "현재환율", "매입환율", "미실현손익"
    if cleaned.iter().any(|h| h == "현재환율") && cleaned.iter().any(|h| h == "미실현손익") {
        return BrokerFormat::Shinhan;
    }

    BrokerFormat::Generic
}

// ───────────────────────── 증권사별 파서 ─────────────────────────

/// 1. KB증권 파서
fn parse_kb(
    rows: &[Vec<Data>],
    headers: &[String],
    default_usd_fx: f64,
) -> Result<Vec<ParsedAccountData>> {
    let mut gubun_indices = Vec::new();
    let mut col_account = None;
    let mut col_name = None;
    let mut col_profit = None;
    let mut col_return = None;
    let mut col_qty = None;
    let mut col_cost = None;
    let mut col_purchase = None;
    let mut col_eval = None;

    for (i, h) in headers.iter().enumerate() {
        let c = clean_header(h);
        if c == "구분" {
            gubun_indices.push(i);
        } else if c == "계좌번호" {
            col_account = Some(i);
        } else if c == "종목명" {
            col_name = Some(i);
        } else if c == "평가손익" {
            col_profit = Some(i);
        } else if c == "손익률" {
            col_return = Some(i);
        } else if c == "잔고수량" {
            col_qty = Some(i);
        } else if c == "매입단가" {
            col_cost = Some(i);
        } else if c == "매입금액" {
            col_purchase = Some(i);
        } else if c == "평가금액" {
            col_eval = Some(i);
        }
    }

    let col_account = col_account.ok_or_else(|| anyhow!("KB증권: 계좌번호 열을 찾을 수 없습니다"))?;
    let col_eval = col_eval.ok_or_else(|| anyhow!("KB증권: 평가금액 열을 찾을 수 없습니다"))?;
    let col_gubun0 = gubun_indices.first().copied().unwrap_or(0);
    let col_gubun1 = gubun_indices.get(1).copied().unwrap_or(3);

    let mut detected_usd_fx = None;
    for row in rows {
        let gubun0 = cell_str(row.get(col_gubun0));
        let qty = col_qty.and_then(|c| cell_f64(row.get(c))).unwrap_or(0.0);
        let eval_krw = cell_f64(row.get(col_eval)).unwrap_or(0.0);
        if gubun0.contains("외화예수금") && qty > 0.0 && eval_krw > 0.0 {
            detected_usd_fx = Some(eval_krw / qty);
            break;
        }
    }
    let usd_fx = detected_usd_fx.unwrap_or(default_usd_fx);

    let mut account_map: BTreeMap<String, (AccountType, Vec<ParsedHolding>)> = BTreeMap::new();

    for row in rows {
        let acc_num = cell_str(row.get(col_account));
        if acc_num.is_empty() {
            continue;
        }

        let gubun0 = cell_str(row.get(col_gubun0));
        let _gubun1 = cell_str(row.get(col_gubun1));
        let raw_name = col_name.map(|c| cell_str(row.get(c))).unwrap_or_default();
        let eval_krw = cell_f64(row.get(col_eval)).unwrap_or(0.0);
        let qty = col_qty.and_then(|c| cell_f64(row.get(c)));
        let cost = col_cost.and_then(|c| cell_f64(row.get(c)));
        let purchase_krw = col_purchase.and_then(|c| cell_f64(row.get(c)));
        let profit_krw = col_profit.and_then(|c| cell_f64(row.get(c)));
        let ret_rate = col_return.and_then(|c| cell_f64(row.get(c)));

        let acc_type = if gubun0.contains("CMA") || acc_num.ends_with("-02") {
            AccountType::Cma
        } else {
            AccountType::General
        };

        let entry = account_map.entry(acc_num.clone()).or_insert_with(|| (acc_type, Vec::new()));
        if acc_type == AccountType::Cma {
            entry.0 = AccountType::Cma;
        }

        if gubun0 == "외화주식" {
            if raw_name.is_empty() {
                continue;
            }
            let mv_usd = eval_krw / usd_fx;
            let p_usd = qty.filter(|q| *q > 0.0).map(|q| mv_usd / q);
            let cost_usd = cost;
            let purchase_usd = match (qty, cost_usd) {
                (Some(q), Some(c)) => Some(q * c),
                _ => purchase_krw.map(|p| p / usd_fx),
            };
            let gain_usd = match (mv_usd, purchase_usd) {
                (mv, Some(pu)) => Some(mv - pu),
                _ => profit_krw.map(|p| p / usd_fx),
            };

            entry.1.push(ParsedHolding {
                name: raw_name,
                symbol: None,
                currency: "USD".into(),
                quantity: qty,
                price: p_usd,
                market_value: mv_usd,
                cost_basis: cost_usd,
                purchase_amount: purchase_usd,
                unrealized_gain: gain_usd,
                return_rate: ret_rate,
                asset_class: Some("equity".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        } else if gubun0 == "주식" {
            if raw_name.is_empty() {
                continue;
            }
            let p = match (eval_krw, qty) {
                (e, Some(q)) if q > 0.0 => Some(e / q),
                _ => None,
            };
            entry.1.push(ParsedHolding {
                name: raw_name,
                symbol: None,
                currency: "KRW".into(),
                quantity: qty,
                price: p,
                market_value: eval_krw,
                cost_basis: cost,
                purchase_amount: purchase_krw,
                unrealized_gain: profit_krw,
                return_rate: ret_rate,
                asset_class: Some("equity".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        } else if gubun0 == "외화예수금" {
            let usd_balance = qty.unwrap_or(0.0);
            if usd_balance > 0.0 || eval_krw > 0.0 {
                let bal = if usd_balance > 0.0 { usd_balance } else { eval_krw / usd_fx };
                entry.1.push(ParsedHolding {
                    name: "외화예수금 (USD)".into(),
                    symbol: None,
                    currency: "USD".into(),
                    quantity: Some(bal),
                    price: Some(1.0),
                    market_value: bal,
                    cost_basis: Some(1.0),
                    purchase_amount: Some(bal),
                    unrealized_gain: Some(0.0),
                    return_rate: Some(0.0),
                    asset_class: Some("cash".into()),
                    sector_name: None,
                    strategy_tags: Vec::new(),
                });
            }
        } else if gubun0 == "예수금" {
            if eval_krw > 0.0 {
                entry.1.push(ParsedHolding {
                    name: "원화 예수금".into(),
                    symbol: None,
                    currency: "KRW".into(),
                    quantity: Some(eval_krw),
                    price: Some(1.0),
                    market_value: eval_krw,
                    cost_basis: Some(1.0),
                    purchase_amount: Some(eval_krw),
                    unrealized_gain: Some(0.0),
                    return_rate: Some(0.0),
                    asset_class: Some("cash".into()),
                    sector_name: None,
                    strategy_tags: Vec::new(),
                });
            }
        } else if gubun0 == "CMA 예수금"
            && eval_krw > 0.0
        {
            entry.1.push(ParsedHolding {
                name: "CMA 예수금".into(),
                symbol: None,
                currency: "KRW".into(),
                quantity: Some(eval_krw),
                price: Some(1.0),
                market_value: eval_krw,
                cost_basis: Some(1.0),
                purchase_amount: Some(eval_krw),
                unrealized_gain: Some(0.0),
                return_rate: Some(0.0),
                asset_class: Some("cash".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        }
    }

    Ok(account_map
        .into_iter()
        .map(|(num, (atype, h))| ParsedAccountData {
            company: "KB증권".into(),
            account_number: num,
            account_type: atype,
            holdings: h,
        })
        .collect())
}

/// 2. 메리츠증권 파서
fn parse_meritz(
    rows: &[Vec<Data>],
    headers: &[String],
    default_usd_fx: f64,
) -> Result<Vec<ParsedAccountData>> {
    let mut col_account = None;
    let mut col_code = None;
    let mut col_name = None;
    let mut col_qty = None;
    let mut col_purchase = None;
    let mut col_eval = None;
    let mut col_profit = None;
    let mut col_return = None;
    let mut col_type = None;

    for (i, h) in headers.iter().enumerate() {
        let c = clean_header(h);
        if c == "계좌번호" {
            col_account = Some(i);
        } else if c == "종목코드" {
            col_code = Some(i);
        } else if c == "종목명" {
            col_name = Some(i);
        } else if c == "잔고수량" {
            col_qty = Some(i);
        } else if c == "매수금액" {
            col_purchase = Some(i);
        } else if c == "평가금액" {
            col_eval = Some(i);
        } else if c == "평가손익" {
            col_profit = Some(i);
        } else if c == "수익률" {
            col_return = Some(i);
        } else if c == "잔고구분" {
            col_type = Some(i);
        }
    }

    let col_account = col_account.ok_or_else(|| anyhow!("메리츠증권: 계좌번호 열을 찾을 수 없습니다"))?;
    let col_name = col_name.ok_or_else(|| anyhow!("메리츠증권: 종목명 열을 찾을 수 없습니다"))?;
    let col_eval = col_eval.ok_or_else(|| anyhow!("메리츠증권: 평가금액 열을 찾을 수 없습니다"))?;

    let mut account_map: BTreeMap<String, Vec<ParsedHolding>> = BTreeMap::new();

    for row in rows {
        let acc_num = cell_str(row.get(col_account));
        let name = cell_str(row.get(col_name));
        if acc_num.is_empty() || name.is_empty() {
            continue;
        }

        let raw_code = col_code.map(|c| cell_str(row.get(c))).unwrap_or_default();
        let qty = col_qty.and_then(|c| cell_f64(row.get(c)));
        let eval_krw = cell_f64(row.get(col_eval)).unwrap_or(0.0);
        let purchase_krw = col_purchase.and_then(|c| cell_f64(row.get(c)));
        let profit_krw = col_profit.and_then(|c| cell_f64(row.get(c)));
        let ret_rate = col_return.and_then(|c| cell_f64(row.get(c)));
        let balance_type = col_type.map(|c| cell_str(row.get(c))).unwrap_or_default();

        let is_foreign = balance_type.contains("해외주식")
            || raw_code.ends_with(".OQ")
            || raw_code.ends_with(".NY")
            || (!raw_code.starts_with('A') && raw_code.contains('.'));

        if is_foreign {
            let symbol = if let Some((base, _)) = raw_code.split_once('.') {
                base.to_ascii_uppercase()
            } else if !raw_code.is_empty() {
                raw_code.to_ascii_uppercase()
            } else {
                String::new()
            };

            let mv_usd = eval_krw / default_usd_fx;
            let p_usd = qty.filter(|q| *q > 0.0).map(|q| mv_usd / q);
            let purchase_usd = purchase_krw.map(|p| p / default_usd_fx);
            let cost_usd = match (purchase_usd, qty) {
                (Some(pu), Some(q)) if q > 0.0 => Some(pu / q),
                _ => None,
            };
            let gain_usd = profit_krw.map(|p| p / default_usd_fx);

            let asset_class = if symbol == "SGOV" || name.contains("TREASURY") {
                "bond"
            } else {
                "equity"
            };

            account_map.entry(acc_num).or_default().push(ParsedHolding {
                name,
                symbol: (!symbol.is_empty()).then_some(symbol),
                currency: "USD".into(),
                quantity: qty,
                price: p_usd,
                market_value: mv_usd,
                cost_basis: cost_usd,
                purchase_amount: purchase_usd,
                unrealized_gain: gain_usd,
                return_rate: ret_rate,
                asset_class: Some(asset_class.into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        } else {
            let symbol = if raw_code.starts_with('A') && raw_code.len() == 7 {
                format!("{}.KS", &raw_code[1..])
            } else if !raw_code.is_empty() {
                raw_code
            } else {
                String::new()
            };

            let p = match (eval_krw, qty) {
                (e, Some(q)) if q > 0.0 => Some(e / q),
                _ => None,
            };
            let cost = match (purchase_krw, qty) {
                (Some(pu), Some(q)) if q > 0.0 => Some(pu / q),
                _ => None,
            };

            account_map.entry(acc_num).or_default().push(ParsedHolding {
                name,
                symbol: (!symbol.is_empty()).then_some(symbol),
                currency: "KRW".into(),
                quantity: qty,
                price: p,
                market_value: eval_krw,
                cost_basis: cost,
                purchase_amount: purchase_krw,
                unrealized_gain: profit_krw,
                return_rate: ret_rate,
                asset_class: Some("equity".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        }
    }

    Ok(account_map
        .into_iter()
        .map(|(num, h)| ParsedAccountData {
            company: "메리츠증권".into(),
            account_number: num,
            account_type: AccountType::General,
            holdings: h,
        })
        .collect())
}

/// 3. 미래에셋증권 파서
fn parse_mirae(
    rows: &[Vec<Data>],
    headers: &[String],
    default_account: Option<&str>,
) -> Result<Vec<ParsedAccountData>> {
    let mut col_type = None;
    let mut col_name = None;
    let mut col_qty = None;
    let mut col_cost = None;
    let mut col_purchase = None;
    let mut col_price = None;
    let mut col_eval = None;
    let mut col_profit = None;
    let mut col_return = None;

    for (i, h) in headers.iter().enumerate() {
        let c = clean_header(h);
        if c == "유형" {
            col_type = Some(i);
        } else if c == "종목명" {
            col_name = Some(i);
        } else if c == "보유량" {
            col_qty = Some(i);
        } else if c == "평균단가" {
            col_cost = Some(i);
        } else if c == "매입금액" {
            col_purchase = Some(i);
        } else if c == "현재가" {
            col_price = Some(i);
        } else if c == "평가금액" {
            col_eval = Some(i);
        } else if c == "평가손익" {
            col_profit = Some(i);
        } else if c == "수익률" {
            col_return = Some(i);
        }
    }

    let col_name = col_name.ok_or_else(|| anyhow!("미래에셋증권: 종목명 열을 찾을 수 없습니다"))?;
    let col_eval = col_eval.ok_or_else(|| anyhow!("미래에셋증권: 평가금액 열을 찾을 수 없습니다"))?;

    let account_num = default_account.unwrap_or("미래에셋-기본").to_string();
    let mut holdings = Vec::new();

    for row in rows {
        let name = cell_str(row.get(col_name));
        if name.is_empty() {
            continue;
        }

        let row_type = col_type.map(|c| cell_str(row.get(c))).unwrap_or_default();
        let qty = col_qty.and_then(|c| cell_f64(row.get(c)));
        let cost = col_cost.and_then(|c| cell_f64(row.get(c)));
        let purchase = col_purchase.and_then(|c| cell_f64(row.get(c)));
        let price = col_price.and_then(|c| cell_f64(row.get(c)));
        let eval = cell_f64(row.get(col_eval)).unwrap_or(0.0);
        let profit = col_profit.and_then(|c| cell_f64(row.get(c)));
        let ret_rate = col_return.and_then(|c| cell_f64(row.get(c)));

        if row_type.contains("CMA") || name.contains("CMA") {
            holdings.push(ParsedHolding {
                name,
                symbol: None,
                currency: "KRW".into(),
                quantity: qty,
                price: Some(1.0),
                market_value: eval,
                cost_basis: Some(1.0),
                purchase_amount: purchase.or(Some(eval)),
                unrealized_gain: profit.or(Some(0.0)),
                return_rate: ret_rate.or(Some(0.0)),
                asset_class: Some("cash".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        } else if name.contains("JPY HEDGED") || name.contains("2621") {
            holdings.push(ParsedHolding {
                name,
                symbol: Some("2621.T".into()),
                currency: "JPY".into(),
                quantity: qty,
                price,
                market_value: eval,
                cost_basis: cost,
                purchase_amount: purchase,
                unrealized_gain: profit,
                return_rate: ret_rate,
                asset_class: Some("bond".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        } else {
            holdings.push(ParsedHolding {
                name,
                symbol: None,
                currency: "USD".into(),
                quantity: qty,
                price,
                market_value: eval,
                cost_basis: cost,
                purchase_amount: purchase,
                unrealized_gain: profit,
                return_rate: ret_rate,
                asset_class: Some("equity".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        }
    }

    Ok(vec![ParsedAccountData {
        company: "미래에셋증권".into(),
        account_number: account_num,
        account_type: AccountType::General,
        holdings,
    }])
}

/// 4. 삼성증권 파서
fn parse_samsung(rows: &[Vec<Data>], headers: &[String]) -> Result<Vec<ParsedAccountData>> {
    let mut col_account = None;
    let mut col_type = None;
    let mut col_name = None;
    let mut col_qty = None;
    let mut col_cost = None;
    let mut col_price = None;
    let mut col_eval = None;
    let mut col_purchase = None;
    let mut col_profit = None;
    let mut col_return = None;

    for (i, h) in headers.iter().enumerate() {
        let c = clean_header(h);
        if c == "계좌번호" {
            col_account = Some(i);
        } else if c == "계좌유형" {
            col_type = Some(i);
        } else if c == "종목명" {
            col_name = Some(i);
        } else if c == "잔고수량" {
            col_qty = Some(i);
        } else if c == "매수단가" {
            col_cost = Some(i);
        } else if c == "현재가" {
            col_price = Some(i);
        } else if c == "평가금액" {
            col_eval = Some(i);
        } else if c == "매수금액" {
            col_purchase = Some(i);
        } else if c == "평가손익" {
            col_profit = Some(i);
        } else if c == "수익률" {
            col_return = Some(i);
        }
    }

    let col_account = col_account.ok_or_else(|| anyhow!("삼성증권: 계좌번호 열을 찾을 수 없습니다"))?;
    let col_name = col_name.ok_or_else(|| anyhow!("삼성증권: 종목명 열을 찾을 수 없습니다"))?;
    let col_eval = col_eval.ok_or_else(|| anyhow!("삼성증권: 평가금액 열을 찾을 수 없습니다"))?;

    let mut account_map: BTreeMap<String, (AccountType, Vec<ParsedHolding>)> = BTreeMap::new();

    for row in rows {
        let acc_num = cell_str(row.get(col_account));
        let name = cell_str(row.get(col_name));
        if acc_num.is_empty() || name.is_empty() {
            continue;
        }

        let type_str = col_type.map(|c| cell_str(row.get(c))).unwrap_or_default();
        let acc_type = if type_str.contains("금현물") || name.contains("금 99.99") {
            AccountType::Gold
        } else if type_str.contains("CMA") {
            AccountType::Cma
        } else if type_str.contains("연금") {
            AccountType::PensionSavings
        } else if type_str.contains("ISA") {
            AccountType::Isa
        } else {
            AccountType::General
        };

        let qty = col_qty.and_then(|c| cell_f64(row.get(c)));
        let cost = col_cost.and_then(|c| cell_f64(row.get(c)));
        let price = col_price.and_then(|c| cell_f64(row.get(c)));
        let eval = cell_f64(row.get(col_eval)).unwrap_or(0.0);
        let purchase = col_purchase.and_then(|c| cell_f64(row.get(c)));
        let profit = col_profit.and_then(|c| cell_f64(row.get(c)));
        let mut ret_rate = col_return.and_then(|c| cell_f64(row.get(c)));

        if let Some(r) = ret_rate
            && (-1.0..=1.0).contains(&r)
            && r != 0.0
        {
            ret_rate = Some(r * 100.0);
        }

        let asset_class = if acc_type == AccountType::Gold || name.starts_with("금 ") {
            "gold"
        } else if name.contains("채권") || name.contains("단기채") {
            "bond"
        } else if name.contains("예수금") || name.contains("현금잔고") {
            "cash"
        } else {
            "equity"
        };

        let entry = account_map.entry(acc_num).or_insert_with(|| (acc_type, Vec::new()));
        if acc_type == AccountType::Gold {
            entry.0 = AccountType::Gold;
        }

        entry.1.push(ParsedHolding {
            name,
            symbol: None,
            currency: "KRW".into(),
            quantity: qty,
            price,
            market_value: eval,
            cost_basis: cost,
            purchase_amount: purchase,
            unrealized_gain: profit,
            return_rate: ret_rate,
            asset_class: Some(asset_class.into()),
            sector_name: None,
            strategy_tags: Vec::new(),
        });
    }

    Ok(account_map
        .into_iter()
        .map(|(num, (atype, h))| ParsedAccountData {
            company: "삼성증권".into(),
            account_number: num,
            account_type: atype,
            holdings: h,
        })
        .collect())
}

/// 5. 신한투자증권 파서
fn parse_shinhan(
    rows: &[Vec<Data>],
    headers: &[String],
    default_account: Option<&str>,
) -> Result<Vec<ParsedAccountData>> {
    let mut col_code = None;
    let mut col_name = None;
    let mut col_qty = None;
    let mut col_cost = None;
    let mut col_price = None;
    let mut col_purchase = None;
    let mut col_eval = None;
    let mut col_profit = None;
    let mut col_return = None;
    let mut col_fx = None;

    for (i, h) in headers.iter().enumerate() {
        let c = clean_header(h);
        if c == "종목코드" {
            col_code = Some(i);
        } else if c == "종목명" {
            col_name = Some(i);
        } else if c == "잔고수량" {
            col_qty = Some(i);
        } else if c == "평균단가" {
            col_cost = Some(i);
        } else if c == "현재가" {
            col_price = Some(i);
        } else if c == "매입금액" {
            col_purchase = Some(i);
        } else if c == "평가금액" {
            col_eval = Some(i);
        } else if c == "미실현손익" {
            col_profit = Some(i);
        } else if c == "손익률" {
            col_return = Some(i);
        } else if c == "현재환율" {
            col_fx = Some(i);
        }
    }

    let col_name = col_name.ok_or_else(|| anyhow!("신한투자증권: 종목명 열을 찾을 수 없습니다"))?;
    let col_eval = col_eval.ok_or_else(|| anyhow!("신한투자증권: 평가금액 열을 찾을 수 없습니다"))?;

    let account_num = default_account.unwrap_or("신한-기본").to_string();
    let mut holdings = Vec::new();

    for row in rows {
        let name = cell_str(row.get(col_name));
        if name.is_empty() {
            continue;
        }

        let raw_code = col_code.map(|c| cell_str(row.get(c))).unwrap_or_default();
        let qty = col_qty.and_then(|c| cell_f64(row.get(c)));
        let cost = col_cost.and_then(|c| cell_f64(row.get(c)));
        let price = col_price.and_then(|c| cell_f64(row.get(c)));
        let eval_krw = cell_f64(row.get(col_eval)).unwrap_or(0.0);
        let ret_rate = col_return.and_then(|c| cell_f64(row.get(c)));
        let fx = col_fx.and_then(|c| cell_f64(row.get(c))).unwrap_or(1.0);

        let is_jpy = raw_code.starts_with("JP");
        if is_jpy {
            let symbol = if raw_code == "JP3343200006" {
                "8136.T".to_string()
            } else if raw_code == "JP3756600007" {
                "7974.T".to_string()
            } else {
                raw_code
            };

            let p_jpy = price;
            let cost_jpy = cost;
            let mv_jpy = match (qty, p_jpy) {
                (Some(q), Some(p)) => q * p,
                _ if fx > 0.0 => eval_krw / fx,
                _ => eval_krw,
            };
            let purchase_jpy = match (qty, cost_jpy) {
                (Some(q), Some(c)) => Some(q * c),
                _ => None,
            };
            let gain_jpy = purchase_jpy.map(|pu| mv_jpy - pu);

            holdings.push(ParsedHolding {
                name,
                symbol: Some(symbol),
                currency: "JPY".into(),
                quantity: qty,
                price: p_jpy,
                market_value: mv_jpy,
                cost_basis: cost_jpy,
                purchase_amount: purchase_jpy,
                unrealized_gain: gain_jpy,
                return_rate: ret_rate,
                asset_class: Some("equity".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        } else {
            holdings.push(ParsedHolding {
                name,
                symbol: (!raw_code.is_empty()).then_some(raw_code),
                currency: "KRW".into(),
                quantity: qty,
                price,
                market_value: eval_krw,
                cost_basis: cost,
                purchase_amount: col_purchase.and_then(|c| cell_f64(row.get(c))),
                unrealized_gain: col_profit.and_then(|c| cell_f64(row.get(c))),
                return_rate: ret_rate,
                asset_class: Some("equity".into()),
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        }
    }

    Ok(vec![ParsedAccountData {
        company: "신한투자증권".into(),
        account_number: account_num,
        account_type: AccountType::General,
        holdings,
    }])
}

/// 6. 일반/공통 파서 (열 이름 자동 매핑)
fn parse_generic(
    rows: &[Vec<Data>],
    headers: &[String],
    default_company: Option<&str>,
    default_account: Option<&str>,
) -> Result<Vec<ParsedAccountData>> {
    let mut col_account = None;
    let mut col_name = None;
    let mut col_code = None;
    let mut col_qty = None;
    let mut col_price = None;
    let mut col_eval = None;
    let mut col_cost = None;
    let mut col_purchase = None;
    let mut col_profit = None;
    let mut col_return = None;
    let mut col_currency = None;

    for (i, h) in headers.iter().enumerate() {
        let c = clean_header(h).to_lowercase();
        if c.contains("계좌번호") || c == "account" || c == "계좌" {
            col_account = Some(i);
        } else if c.contains("종목명") || c == "name" || c.contains("상품명") {
            col_name = Some(i);
        } else if c.contains("종목코드") || c == "symbol" || c == "ticker" || c == "코드" {
            col_code = Some(i);
        } else if c.contains("잔고수량") || c.contains("수량") || c.contains("보유량") || c == "qty" {
            col_qty = Some(i);
        } else if c.contains("현재가") || c.contains("종가") || c == "price" {
            col_price = Some(i);
        } else if c.contains("평가금액") || c.contains("평가액") || c == "market_value" {
            col_eval = Some(i);
        } else if c.contains("매입단가") || c.contains("평균단가") || c.contains("매수단가") || c == "cost" {
            col_cost = Some(i);
        } else if c.contains("매입금액") || c.contains("매수금액") || c == "purchase" {
            col_purchase = Some(i);
        } else if c.contains("평가손익") || c.contains("미실현손익") || c == "gain" || c == "profit" {
            col_profit = Some(i);
        } else if c.contains("손익률") || c.contains("수익률") || c == "return" {
            col_return = Some(i);
        } else if c.contains("통화") || c == "currency" {
            col_currency = Some(i);
        }
    }

    let col_name = col_name.ok_or_else(|| anyhow!("엑셀에서 종목명 열을 찾을 수 없습니다"))?;
    let default_comp = default_company.unwrap_or("기타증권").to_string();
    let default_acc = default_account.unwrap_or("기본계좌").to_string();

    let mut account_map: BTreeMap<String, Vec<ParsedHolding>> = BTreeMap::new();

    for row in rows {
        let name = cell_str(row.get(col_name));
        if name.is_empty() {
            continue;
        }

        let acc_num = col_account
            .map(|c| cell_str(row.get(c)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_acc.clone());

        let code = col_code.map(|c| cell_str(row.get(c))).filter(|s| !s.is_empty());
        let qty = col_qty.and_then(|c| cell_f64(row.get(c)));
        let price = col_price.and_then(|c| cell_f64(row.get(c)));
        let mut eval = col_eval.and_then(|c| cell_f64(row.get(c))).unwrap_or(0.0);
        if eval == 0.0 && let (Some(q), Some(p)) = (qty, price) {
            eval = q * p;
        }

        let cost = col_cost.and_then(|c| cell_f64(row.get(c)));
        let purchase = col_purchase.and_then(|c| cell_f64(row.get(c)));
        let profit = col_profit.and_then(|c| cell_f64(row.get(c)));
        let ret_rate = col_return.and_then(|c| cell_f64(row.get(c)));
        let curr = col_currency
            .map(|c| cell_str(row.get(c)).to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "KRW".into());

        account_map.entry(acc_num).or_default().push(ParsedHolding {
            name,
            symbol: code,
            currency: curr,
            quantity: qty,
            price,
            market_value: eval,
            cost_basis: cost,
            purchase_amount: purchase,
            unrealized_gain: profit,
            return_rate: ret_rate,
            asset_class: Some("equity".into()),
            sector_name: None,
            strategy_tags: Vec::new(),
        });
    }

    Ok(account_map
        .into_iter()
        .map(|(num, h)| ParsedAccountData {
            company: default_comp.clone(),
            account_number: num,
            account_type: AccountType::General,
            holdings: h,
        })
        .collect())
}

// ───────────────────────── 종목 메타데이터 자동 추론 ─────────────────────────

fn infer_metadata(
    holding: &mut ParsedHolding,
    db_holdings: &[Holding],
    db_sectors: &[Sector],
) {
    let name_trim = holding.name.trim();
    let name_lower = name_trim.to_lowercase();
    let sym_upper = holding.symbol.as_deref().unwrap_or("").trim().to_ascii_uppercase();

    // 1. 기존 DB의 종목과 매칭 (티커 또는 이름 일치)
    for existing in db_holdings {
        let match_symbol = !sym_upper.is_empty()
            && existing
                .symbol
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(&sym_upper))
                .unwrap_or(false);
        let match_name = existing.name.trim().eq_ignore_ascii_case(name_trim);

        if match_symbol || match_name {
            if holding.symbol.is_none() {
                holding.symbol = existing.symbol.clone();
            }
            if holding.asset_class.is_none() {
                holding.asset_class = Some(existing.asset_class.clone());
            }
            if holding.sector_name.is_none()
                && let Some(sec_id) = existing.sector_id
                && let Some(sec) = db_sectors.iter().find(|s| s.id == sec_id)
            {
                holding.sector_name = Some(sec.name.clone());
            }
            if holding.strategy_tags.is_empty() {
                holding.strategy_tags = existing.strategy_tags.clone();
            }
            return;
        }
    }

    // 2. 알려진 주요 자산/종목 사전
    struct KnownRule {
        pattern: &'static str,
        symbol: Option<&'static str>,
        sector: Option<&'static str>,
        asset_class: &'static str,
        tags: &'static [&'static str],
    }

    const RULES: &[KnownRule] = &[
        // AI Infrastructure
        KnownRule { pattern: "엔비디아", symbol: Some("NVDA"), sector: Some("AI Infrastructure"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "nvidia", symbol: Some("NVDA"), sector: Some("AI Infrastructure"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "삼성전자우", symbol: Some("005935.KS"), sector: Some("AI Infrastructure"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "삼성전자", symbol: Some("005930.KS"), sector: Some("AI Infrastructure"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "asml", symbol: Some("ASML"), sector: Some("AI Infrastructure"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "sol ai반도체", symbol: Some("0167A0.KS"), sector: Some("AI Infrastructure"), asset_class: "equity", tags: &[] },
        // AI Companies & Platforms
        KnownRule { pattern: "알파벳", symbol: Some("GOOGL"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "google", symbol: Some("GOOGL"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "팔란티어", symbol: Some("PLTR"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "palantir", symbol: Some("PLTR"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "마이크로소프트", symbol: Some("MSFT"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "microsoft", symbol: Some("MSFT"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        // Digital Platforms
        KnownRule { pattern: "아마존", symbol: Some("AMZN"), sector: Some("Digital Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "amazon", symbol: Some("AMZN"), sector: Some("Digital Platforms"), asset_class: "equity", tags: &[] },
        // Telecom / Connectivity
        KnownRule { pattern: "sk텔레콤", symbol: Some("017670.KS"), sector: Some("Telecom / Connectivity"), asset_class: "equity", tags: &[] },
        // Robotics / Physical AI
        KnownRule { pattern: "에이알엠", symbol: Some("ARM"), sector: Some("Robotics / Physical AI"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "arm ", symbol: Some("ARM"), sector: Some("Robotics / Physical AI"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "arm", symbol: Some("ARM"), sector: Some("Robotics / Physical AI"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "kodex 글로벌로봇", symbol: None, sector: Some("Robotics / Physical AI"), asset_class: "equity", tags: &[] },
        // AI Bio / Precision Medicine
        KnownRule { pattern: "나테라", symbol: Some("NTRA"), sector: Some("AI Bio / Precision Medicine"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "natera", symbol: Some("NTRA"), sector: Some("AI Bio / Precision Medicine"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "템퍼스", symbol: Some("TEM"), sector: Some("AI Bio / Precision Medicine"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "tempus", symbol: Some("TEM"), sector: Some("AI Bio / Precision Medicine"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "제너레이트", symbol: None, sector: Some("AI Bio / Precision Medicine"), asset_class: "equity", tags: &[] },
        // Energy
        KnownRule { pattern: "셰브론", symbol: Some("CVX"), sector: Some("Energy"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "chevron", symbol: Some("CVX"), sector: Some("Energy"), asset_class: "equity", tags: &[] },
        // Power / Utilities
        KnownRule { pattern: "비스트라", symbol: Some("VST"), sector: Some("Power / Utilities"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "vistra", symbol: Some("VST"), sector: Some("Power / Utilities"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "클리어웨이", symbol: Some("CWEN"), sector: Some("Power / Utilities"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "퍼스트에너지", symbol: Some("FE"), sector: Some("Power / Utilities"), asset_class: "equity", tags: &[] },
        // Nuclear
        KnownRule { pattern: "글로벌원자력", symbol: None, sector: Some("Nuclear"), asset_class: "equity", tags: &[] },
        // IP / Content
        KnownRule { pattern: "닌텐도", symbol: Some("7974.T"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "nintendo", symbol: Some("7974.T"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "산리오", symbol: Some("8136.T"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "sanrio", symbol: Some("8136.T"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "디즈니", symbol: Some("DIS"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "disney", symbol: Some("DIS"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "웹툰", symbol: Some("WBTN"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "webtoon", symbol: Some("WBTN"), sector: Some("IP / Content"), asset_class: "equity", tags: &[] },
        // Quantum Computing
        KnownRule { pattern: "아이온큐", symbol: Some("IONQ"), sector: Some("Quantum Computing"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "ionq", symbol: Some("IONQ"), sector: Some("Quantum Computing"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "디웨이브", symbol: Some("QBTS"), sector: Some("Quantum Computing"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "d-wave", symbol: Some("QBTS"), sector: Some("Quantum Computing"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "리게티", symbol: Some("RGTI"), sector: Some("Quantum Computing"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "rigetti", symbol: Some("RGTI"), sector: Some("Quantum Computing"), asset_class: "equity", tags: &[] },
        // Etc / Other Strategies
        KnownRule { pattern: "현대차", symbol: Some("005380.KS"), sector: Some("Etc / Other Strategies"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "jepq", symbol: Some("JEPQ"), sector: Some("Etc / Other Strategies"), asset_class: "equity", tags: &["Income / Covered Call"] },
        KnownRule { pattern: "jp morgan nasdaq", symbol: Some("JEPQ"), sector: Some("Etc / Other Strategies"), asset_class: "equity", tags: &["Income / Covered Call"] },
        // Bond
        KnownRule { pattern: "sgov", symbol: Some("SGOV"), sector: None, asset_class: "bond", tags: &[] },
        KnownRule { pattern: "0-3m treasury", symbol: Some("SGOV"), sector: None, asset_class: "bond", tags: &[] },
        KnownRule { pattern: "20+y us treasury", symbol: Some("2621.T"), sector: None, asset_class: "bond", tags: &[] },
        KnownRule { pattern: "단기채", symbol: None, sector: None, asset_class: "bond", tags: &[] },
        // Gold
        KnownRule { pattern: "금 99.99", symbol: None, sector: None, asset_class: "gold", tags: &[] },
        KnownRule { pattern: "금현물", symbol: None, sector: None, asset_class: "gold", tags: &[] },
        // Cash
        KnownRule { pattern: "예수금", symbol: None, sector: None, asset_class: "cash", tags: &[] },
        KnownRule { pattern: "cma", symbol: None, sector: None, asset_class: "cash", tags: &[] },
    ];

    for rule in RULES {
        if name_lower.contains(rule.pattern) || (!sym_upper.is_empty() && sym_upper.contains(rule.pattern)) {
            if holding.symbol.is_none() {
                holding.symbol = rule.symbol.map(str::to_string);
            }
            if holding.asset_class.is_none() {
                holding.asset_class = Some(rule.asset_class.to_string());
            }
            if holding.sector_name.is_none() {
                holding.sector_name = rule.sector.map(str::to_string);
            }
            if holding.strategy_tags.is_empty() && !rule.tags.is_empty() {
                holding.strategy_tags = rule.tags.iter().map(|&s| s.to_string()).collect();
            }
            return;
        }
    }

    if holding.asset_class.is_none() {
        holding.asset_class = Some("equity".into());
    }
}

// ───────────────────────── 통합 파서 진입점 ─────────────────────────

/// 바이트 버퍼 또는 파일로부터 엑셀을 읽어 증권사 형식 인식 및 데이터 파싱
pub fn parse_xlsx_reader<R: Reader<RS>, RS: Read + Seek>(
    mut reader: R,
    default_account: Option<&str>,
    default_company: Option<&str>,
    usd_fx: f64,
) -> Result<(BrokerFormat, Vec<ParsedAccountData>)> {
    let sheet_names = reader.sheet_names();
    if sheet_names.is_empty() {
        bail!("엑셀 파일에 워크시트가 없습니다");
    }

    let first_sheet = sheet_names[0].clone();
    let range = reader
        .worksheet_range(&first_sheet)
        .map_err(|e| anyhow!("첫 번째 워크시트를 열 수 없습니다: {e:?}"))?;

    let mut rows_iter = range.rows();
    let header_row = rows_iter.next().ok_or_else(|| anyhow!("시트가 비어 있습니다"))?;
    let headers: Vec<String> = header_row.iter().map(|c| cell_str(Some(c))).collect();

    let format = detect_format(&headers);

    let rows: Vec<Vec<Data>> = rows_iter.map(|r| r.to_vec()).collect();

    let account_data = match format {
        BrokerFormat::Kb => parse_kb(&rows, &headers, usd_fx)?,
        BrokerFormat::Meritz => parse_meritz(&rows, &headers, usd_fx)?,
        BrokerFormat::Mirae => parse_mirae(&rows, &headers, default_account)?,
        BrokerFormat::Samsung => parse_samsung(&rows, &headers)?,
        BrokerFormat::Shinhan => parse_shinhan(&rows, &headers, default_account)?,
        BrokerFormat::Generic => parse_generic(&rows, &headers, default_company, default_account)?,
    };

    Ok((format, account_data))
}

// ───────────────────────── DB 저장 및 덮어쓰기 ─────────────────────────

/// 파싱된 계좌/종목 데이터를 DB에 반영한다.
/// 같은 계좌번호의 기존 보유 내역이 있으면 덮어쓰고, xlsx에 없는 종목은 삭제한다.
pub async fn apply_import<C: ConnectionTrait>(
    db: &C,
    format: BrokerFormat,
    mut accounts_data: Vec<ParsedAccountData>,
) -> Result<ImportResult> {
    let mut warnings = Vec::new();
    let mut summaries = Vec::new();

    let db_holdings = crate::model::load_holdings(db).await?;
    let db_sectors = crate::model::load_sectors(db).await?;
    let existing_accounts = crate::model::load_accounts(db).await?;

    for account_data in &mut accounts_data {
        // 1. 계좌 찾기 또는 생성
        let acc_key = account_data
            .account_number
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_uppercase();

        let target_account = existing_accounts.iter().find(|a| {
            a.company.eq_ignore_ascii_case(&account_data.company)
                && a.account_number
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect::<String>()
                    .to_ascii_uppercase()
                    == acc_key
        });

        let ts = now();
        let account_id = match target_account {
            Some(a) => a.id,
            None => {
                let active = account::ActiveModel {
                    id: NotSet,
                    company: Set(account_data.company.clone()),
                    account_number: Set(account_data.account_number.clone()),
                    account_type: Set(account_data.account_type.code().to_string()),
                    created_at: Set(ts.clone()),
                    updated_at: Set(ts.clone()),
                };
                active.insert(db).await?.id
            }
        };

        // 2. 이 계좌의 기존 보유 종목 조회
        let existing_holdings: Vec<holding::Model> = holding::Entity::find()
            .filter(holding::Column::AccountId.eq(account_id))
            .all(db)
            .await?;

        let mut matched_ids = HashSet::new();
        let mut inserted = 0;
        let mut updated = 0;
        let mut holding_names = Vec::new();

        for h in &mut account_data.holdings {
            infer_metadata(h, &db_holdings, &db_sectors);

            let sector_id = if let Some(sec_name) = &h.sector_name {
                db_sectors
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(sec_name))
                    .map(|s| s.id)
            } else {
                None
            };

            let h_sym_upper = h.symbol.as_deref().unwrap_or("").trim().to_ascii_uppercase();
            let h_name_trim = h.name.trim();

            let existing_match = existing_holdings.iter().find(|ex| {
                if matched_ids.contains(&ex.id) {
                    return false;
                }
                let sym_match = !h_sym_upper.is_empty()
                    && ex
                        .symbol
                        .as_deref()
                        .map(|s| s.eq_ignore_ascii_case(&h_sym_upper))
                        .unwrap_or(false);
                let name_match = ex.name.trim().eq_ignore_ascii_case(h_name_trim);
                sym_match || name_match
            });

            match existing_match {
                Some(old) => {
                    matched_ids.insert(old.id);
                    let active = holding::ActiveModel {
                        id: Set(old.id),
                        name: Set(h.name.clone()),
                        symbol: Set(h.symbol.clone().or_else(|| old.symbol.clone())),
                        owner: Set(old.owner.clone()),
                        account_id: Set(Some(account_id)),
                        asset_class: Set(h
                            .asset_class
                            .clone()
                            .unwrap_or_else(|| old.asset_class.clone())),
                        sector_id: Set(sector_id.or(old.sector_id)),
                        currency: Set(h.currency.clone()),
                        quantity: Set(h.quantity),
                        price: Set(h.price),
                        market_value: Set(h.market_value),
                        target_weight: Set(old.target_weight),
                        exposures: Set(old.exposures.clone()),
                        strategy_tags: Set(if !h.strategy_tags.is_empty() {
                            serde_json::to_string(&h.strategy_tags)?
                        } else {
                            old.strategy_tags.clone()
                        }),
                        note: Set(old.note.clone()),
                        cost_basis: Set(h.cost_basis),
                        purchase_amount: Set(h.purchase_amount),
                        unrealized_gain: Set(h.unrealized_gain),
                        return_rate: Set(h.return_rate),
                        created_at: Set(old.created_at.clone()),
                        updated_at: Set(ts.clone()),
                    };
                    active.update(db).await?;
                    updated += 1;
                    holding_names.push(format!("{} (갱신)", h.name));
                }
                None => {
                    let active = holding::ActiveModel {
                        id: NotSet,
                        name: Set(h.name.clone()),
                        symbol: Set(h.symbol.clone()),
                        owner: Set("가족".into()),
                        account_id: Set(Some(account_id)),
                        asset_class: Set(h.asset_class.clone().unwrap_or_else(|| "equity".into())),
                        sector_id: Set(sector_id),
                        currency: Set(h.currency.clone()),
                        quantity: Set(h.quantity),
                        price: Set(h.price),
                        market_value: Set(h.market_value),
                        target_weight: Set(None),
                        exposures: Set("[]".into()),
                        strategy_tags: Set(serde_json::to_string(&h.strategy_tags)?),
                        note: Set(None),
                        cost_basis: Set(h.cost_basis),
                        purchase_amount: Set(h.purchase_amount),
                        unrealized_gain: Set(h.unrealized_gain),
                        return_rate: Set(h.return_rate),
                        created_at: Set(ts.clone()),
                        updated_at: Set(ts.clone()),
                    };
                    active.insert(db).await?;
                    inserted += 1;
                    holding_names.push(format!("{} (신규)", h.name));
                }
            }
        }

        // 3. 덮어쓰기: xlsx에 없는 기존 종목 삭제
        let mut deleted = 0;
        for old in &existing_holdings {
            if !matched_ids.contains(&old.id) {
                holding::Entity::delete_by_id(old.id).exec(db).await?;
                deleted += 1;
                warnings.push(format!(
                    "{} (계좌 {}): 파일에 없는 기존 종목 '{}'이(가) 삭제되었습니다",
                    account_data.company, account_data.account_number, old.name
                ));
            }
        }

        summaries.push(ImportAccountSummary {
            company: account_data.company.clone(),
            account_number: account_data.account_number.clone(),
            account_type: account_data.account_type.label().to_string(),
            inserted,
            updated,
            deleted,
            total: account_data.holdings.len(),
            holdings: holding_names,
        });
    }

    Ok(ImportResult {
        broker_format: format.name().to_string(),
        accounts: summaries,
        warnings,
    })
}

/// 파일 경로에서 임포트 실행
pub async fn import_file(
    db: &DatabaseConnection,
    path: &Path,
    default_account: Option<&str>,
    default_company: Option<&str>,
) -> Result<ImportResult> {
    if !path.is_file() {
        bail!("파일을 찾을 수 없습니다: {}", path.display());
    }

    let usd_fx = fx_rate::Entity::find_by_id("USD".to_string())
        .one(db)
        .await?
        .map(|r| r.rate)
        .unwrap_or(1363.66);

    let reader =
        open_workbook_auto(path).with_context(|| format!("엑셀 파일 열기 실패: {}", path.display()))?;

    let (format, accounts_data) = parse_xlsx_reader(reader, default_account, default_company, usd_fx)?;

    let txn = db.begin().await?;
    let result = apply_import(&txn, format, accounts_data).await?;
    txn.commit().await?;

    Ok(result)
}

/// 메모리 바이트 버퍼에서 임포트 실행 (웹 업로드용)
pub async fn import_bytes(
    db: &DatabaseConnection,
    bytes: Vec<u8>,
    default_account: Option<&str>,
    default_company: Option<&str>,
) -> Result<ImportResult> {
    let usd_fx = fx_rate::Entity::find_by_id("USD".to_string())
        .one(db)
        .await?
        .map(|r| r.rate)
        .unwrap_or(1363.66);

    let cursor = Cursor::new(bytes);
    let reader = Xlsx::new(cursor).context("엑셀 파일 파싱 실패")?;

    let (format, accounts_data) = parse_xlsx_reader(reader, default_account, default_company, usd_fx)?;

    let txn = db.begin().await?;
    let result = apply_import(&txn, format, accounts_data).await?;
    txn.commit().await?;

    Ok(result)
}
