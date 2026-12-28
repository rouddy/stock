//! 증권사별 엑셀 및 CSV 잔고 내역 자동 인식 및 임포트 모듈.
//!
//! 지원 증권사:
//! - KB증권 XLSX/CSV (외화주식, 국내주식, 외화예수금, 원화예수금, CMA 등)
//! - 메리츠증권 (Super365 등 국내/해외 종목코드, 매수금액, 평가손익)
//! - 미래에셋증권 XLS (해외주식, 소수점주식, 외화예수금, CMA/RP)
//! - 삼성증권 (종합, 금현물, 단기채 펀드, 예수금)
//! - 신한투자증권 (해외주식 종목코드, 환율, 매입단가, 현재가)
//! - 일반/공통 형식 (열 이름 자동 매핑)

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail, ensure};
use calamine::{Data, Reader, Sheets, WorkbookProperties, Xls, Xlsx, open_workbook_auto};
use chrono::{DateTime, FixedOffset, NaiveDate, SecondsFormat, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait,
    QueryFilter, QueryOrder, Set,
};
use serde::Serialize;

use crate::portfolio_db::{LocalId, PortfolioDb};
use crate::entity::{account, fx_rate, holding, settings, stock};
use crate::model::{self, Account, AccountType, EQUITY, Sector, Stock};
use crate::ops::{check_date, normalize_currency, now, replace_stock_sectors};
use crate::stock_catalog;

mod identity;
mod preview;
pub use preview::StalePreview;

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
#[derive(Debug, Clone, Serialize)]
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
#[derive(Debug, Clone, Serialize)]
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
    pub created_stocks: usize,
    pub total: usize,
    pub holdings: Vec<String>,
    pub changes: Vec<preview::Change>,
    pub duplicate_groups: Vec<preview::DuplicateGroup>,
}

/// 전체 임포트 결과
#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_id: Option<String>,
    pub dry_run: bool,
    pub valuation_date: Option<String>,
    pub broker_format: String,
    pub accounts: Vec<ImportAccountSummary>,
    /// 이번 가져오기에 포함된 티커·대표 종목 미확인 주식의 원본명.
    pub unresolved_stocks: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub(crate) priced_holding_ids: Vec<i64>,
}

/// 엑셀 임포트 옵션
#[derive(Debug, Clone)]
pub struct ImportOptions<'a> {
    pub preview_id: Option<&'a str>,
    pub account_number: Option<&'a str>,
    pub company: Option<&'a str>,
    /// true이면 DB에 커밋하지 않고 변경 예정 요약만 반환한다
    pub dry_run: bool,
    /// false이면 DB에 등록되지 않은 계좌를 자동 생성하지 않고 오류를 낸다
    pub allow_new_account: bool,
    /// 평가 기준일 (YYYY-MM-DD). None이면 오늘(로컬) 날짜로 갱신한다
    pub valuation_date: Option<&'a str>,
    /// 가져올 보유분에 필요하고 아직 등록되지 않은 통화의 1단위당 원화 환율
    pub fx_rates: Option<&'a BTreeMap<String, f64>>,
}

impl Default for ImportOptions<'_> {
    fn default() -> Self {
        Self {
            preview_id: None,
            account_number: None,
            company: None,
            dry_run: false,
            allow_new_account: true,
            valuation_date: None,
            fx_rates: None,
        }
    }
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

fn symbol_column(headers: &[String]) -> Option<usize> {
    let header = |s: &str| clean_header(s).to_ascii_lowercase();
    headers.iter().position(|s| matches!(header(s).as_str(), "티커" | "ticker" | "symbol"))
        .or_else(|| headers.iter().position(|s| matches!(header(s).as_str(), "종목코드" | "종목번호" | "코드")))
}

/// 국내 주식 엑셀에서 숫자 셀로 저장하며 사라진 앞자리 0과 증권사 접두사를 처리한다.
fn file_symbol(row: &[Data], column: Option<usize>, domestic: bool) -> Option<String> {
    let cell = row.get(column?)?;
    let code = cell_str(Some(cell)).to_ascii_uppercase();
    if matches!(code.as_str(), "" | "-" | "--") {
        return None;
    }
    if domestic {
        if code.len() < 6 && code.bytes().all(|b| b.is_ascii_digit()) {
            return Some(format!("{code:0>6}"));
        }
        if let Some(base) = code.strip_prefix('A')
            && base.len() == 6 && base.as_bytes()[0].is_ascii_digit() && base.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Some(base.to_owned());
        }
        if code.len() == 12 && code.starts_with("KR7") && code.is_ascii() {
            return Some(code[3..9].to_owned());
        }
    }
    Some(code)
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

    // 3. 미래에셋증권: 새 XLS와 이전 서식을 식별한다.
    if cleaned.iter().any(|h| h == "유형")
        && cleaned.iter().any(|h| h == "보유량")
        && (cleaned.iter().any(|h| h == "종목구분")
            || (cleaned.iter().any(|h| h == "종목번호") && cleaned.iter().any(|h| h == "구분")))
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
    let col_code = symbol_column(headers);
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
                symbol: file_symbol(row, col_code, false),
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
                symbol: file_symbol(row, col_code, true),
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
            // 마지막 거래소 접미사만 제거해 BRK.B 같은 주식 종류를 보존한다.
            let code = raw_code.to_ascii_uppercase();
            let symbol = match code.rsplit_once('.') {
                Some((base, "OQ" | "NY" | "O" | "K" | "N" | "AM" | "NAS" | "NYS" | "AMX")) => base.to_owned(),
                _ => code,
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
            } else {
                file_symbol(row, col_code, true).unwrap_or_default()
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
    let columns: BTreeMap<_, _> = headers.iter().enumerate().map(|(i, h)| (clean_header(h), i)).collect();
    let required = |header: &str| {
        columns.get(header).copied().with_context(|| format!("미래에셋증권: {header} 열을 찾을 수 없습니다"))
    };
    let col_type = required("유형")?;
    let col_code = required("종목번호")?;
    let col_name = required("종목명")?;
    let col_eval = required("평가금액")?;

    let account_num = default_account.unwrap_or("미래에셋-기본").to_string();
    let mut holdings = Vec::new();

    for row in rows {
        let name = cell_str(row.get(col_name));
        if name.is_empty() {
            continue;
        }

        let row_type = cell_str(row.get(col_type));
        let code = cell_str(row.get(col_code)).to_ascii_uppercase();
        let (symbol, currency, asset_class) = match row_type.as_str() {
            "통화" => (None, normalize_currency(&code).context("미래에셋증권 예수금의 통화 코드 오류")?, "cash"),
            "원화RP" | "원화예수금" | "예수금" => (None, "KRW".into(), "cash"),
            _ if row_type.contains("CMA") || name.contains("CMA") => (None, "KRW".into(), "cash"),
            "해외주식" | "소수해외" if matches!(code.as_str(), "2621" | "2621.T") => {
                (Some("2621.T".into()), "JPY".into(), "bond")
            }
            "해외주식" | "소수해외" if code.ends_with(".T") => (Some(code), "JPY".into(), "equity"),
            "해외주식" | "소수해외" => ((!code.is_empty()).then_some(code), "USD".into(), "equity"),
            "주식" | "국내주식" | "소수국내" => {
                let code = file_symbol(row, Some(col_code), true).unwrap_or_default();
                let domestic_code = &code;
                let symbol = if domestic_code.len() == 6 && domestic_code.bytes().all(|c| c.is_ascii_alphanumeric()) {
                    Some(format!("{domestic_code}.KS"))
                } else {
                    (!code.is_empty()).then_some(code)
                };
                (symbol, "KRW".into(), "equity")
            }
            _ => bail!("미래에셋증권: '{name}' 종목의 잔고 유형 '{row_type}'을(를) 읽을 수 없습니다"),
        };

        let number = |header| columns.get(header).and_then(|&i| cell_f64(row.get(i)));
        let market_value = cell_f64(row.get(col_eval)).filter(|value| value.is_finite())
            .with_context(|| format!("미래에셋증권: '{name}' 종목의 평가금액을 읽을 수 없습니다"))?;
        let is_cash = asset_class == "cash";
        holdings.push(ParsedHolding {
            name,
            symbol,
            currency,
            quantity: number("보유량"),
            price: if is_cash { Some(1.0) } else { number("현재가") },
            market_value,
            cost_basis: if is_cash { Some(1.0) } else { number("평균단가") },
            purchase_amount: number("매입금액").or(is_cash.then_some(market_value)),
            unrealized_gain: number("평가손익").or(is_cash.then_some(0.0)),
            return_rate: number("수익률").or(is_cash.then_some(0.0)),
            asset_class: Some(asset_class.into()),
            sector_name: None,
            strategy_tags: Vec::new(),
        });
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
    let col_code = symbol_column(headers);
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
            symbol: if asset_class == "equity" { file_symbol(row, col_code, true) } else { None },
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
                symbol: file_symbol(row, col_code, true),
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
        } else if c.contains("종목코드") || c == "종목번호" || c == "티커" || c == "symbol" || c == "ticker" || c == "코드" {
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
            symbol: file_symbol(row, col_code, curr == "KRW"),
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

fn find_matching_stock<'a>(
    name_trim: &str,
    sym_upper: &str,
    db_stocks: &'a [Stock],
) -> Option<&'a Stock> {
    if !sym_upper.is_empty() {
        return Stock::by_symbol(db_stocks, sym_upper);
    }
    // 표시명 변경과 무관하게 원본명으로 다시 찾는다. 직접 연결한 원본을 티커 보유 행보다 우선한다.
    let mut matches = db_stocks.iter().filter(|s| s.name.trim().eq_ignore_ascii_case(name_trim));
    if let Some(source) = matches.clone().find(|s| s.symbol.is_none()) {
        return Some(source);
    }
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// 기존 stocks 매칭 및 도메인 사전 추론. 기존 종목을 찾으면 그 stock_id를 반환한다.
fn infer_metadata(
    holding: &mut ParsedHolding,
    db_stocks: &[Stock],
    db_sectors: &[Sector],
) -> Option<i64> {
    let name_trim = holding.name.trim().to_string();
    let name_lower = name_trim.to_lowercase();
    let sym_upper = holding.symbol.as_deref().unwrap_or("").trim().to_ascii_uppercase();

    if holding.asset_class.as_deref() == Some("cash") {
        return db_stocks.iter().find(|s| s.asset_class == "cash" && s.symbol.is_none() && s.name.trim().eq_ignore_ascii_case(&name_trim))
            .map(|s| s.id);
    }

    // 1. 명시된 티커가 있으면 이름이 같은 다른 티커 종목과 합치지 않는다.
    if let Some(existing) = find_matching_stock(&name_trim, &sym_upper, db_stocks)
        && existing.asset_class != "cash" {
        if holding.symbol.is_none() {
            holding.symbol = existing.symbol.clone();
        }
        if holding.asset_class.is_none() {
            holding.asset_class = Some(existing.asset_class.clone());
        }
        if holding.sector_name.is_none() {
            holding.sector_name = model::named_sector_allocations(&existing.sector_weights, db_sectors)
                .into_iter().next().map(|a| a.sector);
        }
        if holding.strategy_tags.is_empty() {
            holding.strategy_tags = existing.strategy_tags.clone();
        }
        return Some(existing.id);
    }
    // 같은 원본명에 여러 티커가 등록돼 있으면 사전 추론으로 임의 선택하지 않는다.
    if sym_upper.is_empty() {
        if db_stocks.iter().any(|s| s.name.trim().eq_ignore_ascii_case(&name_trim)) {
            return None;
        }
        // 일부 주식 잔고는 종목명 열에 티커만 제공한다. USD·CMA 같은 현금명은 여기에 해당하지 않는다.
        if holding.asset_class.as_deref().is_none_or(|class| class == EQUITY)
            && let Some(existing) = Stock::by_symbol(db_stocks, &name_trim)
        {
            return Some(existing.id);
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
        KnownRule { pattern: "알파벳 c", symbol: Some("GOOG"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "알파벳 a", symbol: Some("GOOGL"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "alphabet class a", symbol: Some("GOOGL"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
        KnownRule { pattern: "alphabet class c", symbol: Some("GOOG"), sector: Some("AI Companies & Platforms"), asset_class: "equity", tags: &[] },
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

    let symbol_key = crate::research::canonical_symbol(&sym_upper);
    for rule in RULES {
        // 회사명이 포함된 지수·파생상품이나 다른 회사에 기초 주식의 티커를 붙이지 않는다.
        let name_matches = if rule.symbol.is_some() && rule.asset_class == EQUITY && rule.tags.is_empty() {
            name_lower.strip_prefix(rule.pattern).is_some_and(|suffix| {
                matches!(suffix.trim().trim_end_matches('.'),
                    "" | "a" | "class a" | "보통주" | "adr" | "inc" | "corp" | "corporation"
                    | "holdings" | "holdings plc" | "홀딩스" | "테크놀로지스" | "코퍼레이션"
                    | "퀀텀" | "컴퓨팅" | "ai")
            })
        } else {
            name_lower.contains(rule.pattern)
        };
        let matches = if sym_upper.is_empty() {
            name_matches
        } else {
            rule.symbol.is_some_and(|sym| crate::research::canonical_symbol(sym) == symbol_key)
        };
        if matches {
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
            // 추론된 티커로 기존 stocks(예: 모니터링 등록된 NVIDIA/NVDA)와 다시 매칭
            if let Some(inferred_sym) = holding.symbol.as_deref()
                && let Some(existing) = find_matching_stock(&name_trim, &inferred_sym.to_ascii_uppercase(), db_stocks)
            {
                return Some(existing.id);
            }
            return None;
        }
    }

    if holding.asset_class.is_none() {
        holding.asset_class = Some("equity".into());
    }
    None
}

// ───────────────────────── 통합 파서 진입점 ─────────────────────────

/// 바이트 버퍼 또는 파일로부터 엑셀을 읽어 증권사 형식 인식 및 데이터 파싱
fn parse_workbook<RS: Read + Seek>(
    mut reader: Sheets<RS>,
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
    if format == BrokerFormat::Mirae {
        ensure!(
            matches!(reader, Sheets::Xls(_)) && headers.iter().any(|h| clean_header(h) == "종목번호"),
            "미래에셋증권의 새 잔고 파일(.xls)을 선택하세요"
        );
    }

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

fn parse_kb_csv(bytes: &[u8], usd_fx: f64) -> Result<(BrokerFormat, Vec<ParsedAccountData>)> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let text = encoding_rs::UTF_8.decode_without_bom_handling_and_without_replacement(bytes)
        .or_else(|| encoding_rs::EUC_KR.decode_without_bom_handling_and_without_replacement(bytes))
        .context("CSV 인코딩을 읽을 수 없습니다. UTF-8 또는 CP949 파일을 선택하세요")?;
    let mut csv = csv::Reader::from_reader(text.as_bytes());
    let headers: Vec<String> = csv.headers().context("CSV 헤더를 읽을 수 없습니다")?
        .iter().map(str::to_owned).collect();
    ensure!(detect_format(&headers) == BrokerFormat::Kb, "CSV는 KB증권 잔고 서식을 지원합니다");

    let rows: Vec<Vec<Data>> = csv.records()
        .map(|record| record.map(|row| row.iter().map(|value| Data::String(value.to_owned())).collect()))
        .collect::<csv::Result<_>>()
        .context("CSV 잔고 행을 읽을 수 없습니다")?;
    Ok((BrokerFormat::Kb, parse_kb(&rows, &headers, usd_fx)?))
}

// ───────────────────────── DB 저장 및 덮어쓰기 ─────────────────────────

#[derive(Debug)]
pub struct MissingFxRates {
    pub currencies: Vec<String>,
}

impl fmt::Display for MissingFxRates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "등록되지 않은 환율: {}. 가져오기 화면 또는 시세·환율 API(/api/market-data)에서 1단위당 원화 환율을 등록하세요.",
            self.currencies.join(", ")
        )
    }
}

impl std::error::Error for MissingFxRates {}

async fn register_missing_fx_rates<C: ConnectionTrait>(
    db: &PortfolioDb<C>,
    accounts: &[ParsedAccountData],
    supplied_rates: Option<&BTreeMap<String, f64>>,
) -> Result<()> {
    let registered: HashSet<_> = crate::model::load_fx_rates(db)
        .await?
        .into_iter()
        .map(|rate| rate.currency)
        .collect();
    let mut missing = BTreeSet::new();
    for holding in accounts.iter().flat_map(|account| &account.holdings) {
        if !registered.contains(&holding.currency) {
            normalize_currency(&holding.currency)
                .with_context(|| format!("'{}' 종목의 통화 코드가 올바르지 않습니다", holding.name))?;
            missing.insert(holding.currency.as_str());
        }
    }

    let mut required = Vec::new();
    let mut new_rates = Vec::new();
    for currency in missing {
        match supplied_rates.and_then(|rates| rates.get(currency)) {
            Some(&rate) => {
                ensure!(rate.is_finite() && rate > 0.0, "{currency} 환율은 0보다 커야 합니다");
                ensure!(currency != "KRW" || rate == 1.0, "KRW 환율은 1이어야 합니다");
                new_rates.push((currency, rate));
            }
            None => required.push(currency.to_owned()),
        }
    }
    if !required.is_empty() {
        return Err(MissingFxRates { currencies: required }.into());
    }
    for (currency, rate) in new_rates {
        fx_rate::ActiveModel {
            portfolio_id: Set(db.id),
            currency: Set(currency.to_owned()),
            rate: Set(rate),
            updated_at: Set(now()),
        }
        .insert(&db.conn)
        .await?;
    }
    Ok(())
}

/// 파싱된 계좌/종목 데이터를 DB에 반영한다.
/// 같은 계좌번호의 기존 보유 잔고는 덮어쓰고, 파일에 없는 보유 행은 삭제한다(stocks 마스터 행은 유지).
async fn apply_import(
    db: &PortfolioDb<DatabaseTransaction>,
    format: BrokerFormat,
    accounts_data: Vec<ParsedAccountData>,
    opts: &ImportOptions<'_>,
    snapshot_source: SnapshotSource,
) -> Result<ImportResult> {
    apply_snapshot(db, format, accounts_data, opts, snapshot_source, |_, _| true).await
}

pub enum SnapshotSource {
    AtApply,
    BrokerApi(&'static str),
    Upload(DateTime<Utc>),
}

fn find_import_account<'a>(accounts: &'a [Account], data: &ParsedAccountData) -> Option<&'a Account> {
    let acc_key = data.account_number
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase();
    accounts.iter().find(|account| {
        account.company.eq_ignore_ascii_case(&data.company)
            && account.account_number
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_uppercase()
                == acc_key
    })
}

fn check_upload_time(
    accounts: &[Account],
    accounts_data: &[ParsedAccountData],
    file_time: DateTime<Utc>,
) -> Result<()> {
    for data in accounts_data {
        let Some(last_sync) = find_import_account(accounts, data)
            .and_then(|account| account.last_synced_at.as_deref())
        else {
            continue;
        };
        let last_sync = DateTime::parse_from_rfc3339(last_sync)
            .context("계좌의 마지막 동기화 시각을 읽을 수 없습니다")?;
        ensure!(
            file_time.timestamp_millis() >= last_sync.timestamp_millis(),
            "엑셀 기준 시각({})이 {} {} 계좌의 마지막 동기화 시각({})보다 오래되었습니다 (한국 시간).",
            crate::integrations::kst(file_time).format("%Y-%m-%d %H:%M:%S"),
            data.company,
            data.account_number,
            crate::integrations::kst(last_sync.to_utc()).format("%Y-%m-%d %H:%M:%S"),
        );
    }
    Ok(())
}

pub async fn apply_snapshot(
    db: &PortfolioDb<DatabaseTransaction>,
    format: BrokerFormat,
    mut accounts_data: Vec<ParsedAccountData>,
    opts: &ImportOptions<'_>,
    snapshot_source: SnapshotSource,
    replace: impl Fn(&holding::Model, Option<&Stock>) -> bool,
) -> Result<ImportResult> {
    let mut warnings = Vec::new();
    let mut summaries = Vec::new();
    let mut priced_holding_ids = Vec::new();
    let mut imported = HashSet::new();

    let mut known_accounts = crate::model::load_accounts(db).await?;
    let (file_time, api_provider) = match snapshot_source {
        SnapshotSource::AtApply => (None, None),
        SnapshotSource::BrokerApi(provider) => (None, Some(provider)),
        SnapshotSource::Upload(file_time) => {
            check_upload_time(&known_accounts, &accounts_data, file_time)?;
            (Some(file_time), None)
        }
    };

    let mut known_stocks = crate::model::load_stocks(db).await?;
    let parents: BTreeMap<_, _> = known_stocks.iter().filter_map(|s| Some((s.id, s.parent_id?))).collect();
    let effective_id = |id| parents.get(&id).copied().unwrap_or(id);
    let db_sectors = crate::model::load_sectors(db).await?;
    let mut asset_classes: HashSet<_> = crate::model::load_asset_classes(db)
        .await?
        .into_iter()
        .map(|class| class.code)
        .collect();

    let val_date = match opts.valuation_date {
        Some(d) if !d.trim().is_empty() => check_date("valuation_date", d)?,
        _ => chrono::Local::now().format("%Y-%m-%d").to_string(),
    };

    register_missing_fx_rates(db, &accounts_data, opts.fx_rates).await?;

    let mut processed_accounts = HashSet::new();
    for account_data in &mut accounts_data {
        // 1. 계좌 찾기 또는 생성
        let ts = now();
        let account_id = match find_import_account(&known_accounts, account_data) {
            Some(a) => a.id,
            None => {
                if !opts.allow_new_account {
                    let is_placeholder = matches!(
                        account_data.account_number.as_str(),
                        "미래에셋-기본" | "신한-기본" | "기본계좌"
                    );
                    if is_placeholder {
                        bail!(
                            "{} 엑셀 파일에 계좌번호가 없습니다. list_accounts로 등록된 계좌번호를 확인한 뒤 account_number 인자로 지정하세요",
                            account_data.company
                        );
                    }
                    bail!(
                        "등록되지 않은 계좌입니다: {} {}. 계좌 생성은 REST API(/api/accounts)로 먼저 진행하세요",
                        account_data.company,
                        account_data.account_number
                    );
                }
                let active = account::ActiveModel {
                    portfolio_id: Set(db.id),
                    id: Set(db.next_id(LocalId::Account).await?),
                    company: Set(account_data.company.clone()),
                    account_number: Set(account_data.account_number.clone()),
                    account_type: Set(account_data.account_type.code().to_string()),
                    created_at: Set(ts.clone()),
                    updated_at: Set(ts.clone()),
                    last_synced_at: Set(None),
                };
                let inserted_acc = active.insert(&db.conn).await?;
                let id = inserted_acc.id;
                known_accounts.push(inserted_acc.try_into()?);
                id
            }
        };

        ensure!(processed_accounts.insert(account_id),
            "같은 계좌가 파일에 여러 형식으로 나옵니다. 계좌번호 표기를 통일하세요 ({})", account_data.account_number);
        // 2. 이 계좌의 기존 보유 잔고 조회
        let existing_holdings: Vec<holding::Model> = holding::Entity::find().filter(holding::Column::PortfolioId.eq(db.id))
            .filter(holding::Column::AccountId.eq(account_id))
            .order_by_asc(holding::Column::Id)
            .all(&db.conn)
            .await?;

        let identity = identity::AccountIdentity::load(db, &account_data.company, account_id, api_provider.is_some()).await?;
        let mut used_sources = HashSet::new();
        let mut matched_ids = HashSet::new();
        let mut inserted = 0;
        let mut updated = 0;
        let mut created_stocks = 0;
        let mut holding_names = Vec::new();
        let mut changes = Vec::new();

        // 같은 파일 안에 동명 종목이 둘 이상이면 코드가 생겨도 기존 미확인 행에 덮어쓰지 않는다.
        let mut name_counts = BTreeMap::new();
        for item in &account_data.holdings {
            *name_counts.entry((item.currency.clone(), item.name.trim().to_ascii_uppercase())).or_insert(0) += 1;
        }
        for h in &mut account_data.holdings {
            // 증권사에 따라 예수금의 코드 열에 통화(USD 등)가 들어 있다.
            if h.asset_class.as_deref() == Some("cash")
                || (api_provider.is_none() && (h.name.contains("예수금") || h.name.contains("현금잔고")))
            {
                h.asset_class = Some("cash".into());
                h.symbol = None;
            }
            h.symbol = h.symbol.as_deref().map(str::trim).filter(|s| !matches!(*s, "" | "-" | "--")).map(str::to_ascii_uppercase);
            let supplied_symbol = h.symbol.clone();
            let broker_supplied_code = api_provider.is_some() && h.symbol.is_some();
            let unique = name_counts[&(h.currency.clone(), h.name.trim().to_ascii_uppercase())] == 1;
            let mut decision = identity.resolve(db, h, &known_stocks, &db_sectors, unique, &used_sources).await?;
            if matches!(decision.evidence, "rule" | "name")
                && let Some(code) = h.symbol.as_deref().or_else(|| decision.stock
                    .and_then(|id| known_stocks.iter().find(|s| s.id==id))
                    .and_then(|s| s.symbol.as_deref()))
                && let Some(reason) = crate::stock_listings::automatic_conflict(&db.conn, code, &h.currency).await? {
                decision = identity::Decision::review(h, None, reason);
            }
            if decision.conflict.is_none() && let Some(code) = h.symbol.as_deref()
                && h.asset_class.as_deref().is_none_or(|ac| ac == EQUITY) {
                if broker_supplied_code {
                    crate::stock_listings::register(&db.conn, h.name.trim(), code, stock_catalog::exchange_hint(code), "broker").await?;
                } else if decision.stock.is_none() {
                    let key = crate::research::canonical_symbol(code);
                    crate::stock_listings::register(&db.conn, &key, code, stock_catalog::exchange_hint(code), "file").await?;
                }
            }
            let prior_source = decision.prior;
            if let Some(reason) = &decision.conflict {
                warnings.push(format!("{} · {} · {} — {reason}", account_data.company, account_data.account_number, h.name));
            }
            if decision.split {
                warnings.push(format!("{} · {} — 다른 계좌의 원본은 유지하고 이 계좌의 잔고만 분리합니다. 목표 비중을 확인하세요.",
                    account_data.account_number, h.name));
            }
            let stock_id = match decision.stock {
                Some(sid) => sid,
                // 동일 계좌·통화의 미확인 원본에만 직접 받은 코드나 확인된 별칭을 적용한다.
                None if !decision.split && let (Some(symbol), Some(idx)) = (h.symbol.as_deref(), prior_source) => {
                    let source = &mut known_stocks[idx];
                    let active = stock::ActiveModel {
                        updated_at: Set(ts.clone()),
                        ..Default::default()
                    };
                    stock_catalog::save(db, Some(source.id), active, &source.name, Some(symbol), None).await?;
                    source.symbol = Some(symbol.to_owned());
                    source.id
                }
                None => {
                    let ac = h.asset_class.clone().unwrap_or_else(|| EQUITY.into());
                    if !asset_classes.contains(&ac) {
                        ensure!(
                            ac == "gold",
                            "'{}' 종목의 자산군 '{ac}'이(가) 등록되어 있지 않습니다. 자산 배분 설정에서 자산군을 등록하세요.",
                            h.name
                        );
                        let insert = if db.conn.get_database_backend() == sea_orm::DbBackend::MySql {
                            "INSERT INTO portfolio_asset_classes(portfolio_id,code,name,sort_order) VALUES(?,'gold','금',4) ON DUPLICATE KEY UPDATE code=code"
                        } else {
                            "INSERT INTO portfolio_asset_classes(portfolio_id,code,name,sort_order) VALUES(?,'gold','금',4) ON CONFLICT(portfolio_id,code) DO NOTHING"
                        };
                        db.conn.execute_raw(db.statement(insert)).await?;
                        asset_classes.insert(ac.clone());
                    }
                    let sector_id = if ac == EQUITY {
                        h.sector_name.as_deref().and_then(|sec_name| {
                            db_sectors
                                .iter()
                                .find(|s| s.name.eq_ignore_ascii_case(sec_name))
                                .map(|s| s.id)
                        })
                    } else {
                        None
                    };
                    let symbol = h
                        .symbol
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_ascii_uppercase);
                    let split_from = prior_source.filter(|_| decision.split).map(|i| &known_stocks[i]);
                    let active = stock::ActiveModel {
                        family_only: Set(false),
                        asset_class: Set(ac),
                        target_weight: Set(None),
                        exposures: Set(serde_json::to_string(split_from.map_or(&[][..], |s| &s.exposures))?),
                        strategy_tags: Set(serde_json::to_string(split_from.map_or(&h.strategy_tags, |s| &s.strategy_tags))?),
                        note: Set(split_from.and_then(|s| s.note.clone())),
                        created_at: Set(ts.clone()),
                        updated_at: Set(ts.clone()),
                        ..Default::default()
                    };
                    let sid = stock_catalog::save(db, None, active, h.name.trim(), symbol.as_deref(),
                        split_from.and_then(|s| s.display_name.as_deref())).await?;
                    let mut new_stock = model::load_stock(db, sid).await?.context("등록한 종목을 찾을 수 없습니다")?;
                    if let Some(original) = split_from {
                        new_stock.sector_weights.clone_from(&original.sector_weights);
                        replace_stock_sectors(db, new_stock.id, &new_stock.sector_weights).await?;
                        db.conn.execute_raw(stock_catalog::sql(&db.conn,
                            "UPDATE portfolio_stock_mappings SET stock_id=?
                             WHERE portfolio_id=? AND account_id=? AND currency=? AND stock_id=?",
                            [sid.into(), db.id.into(), account_id.into(), h.currency.as_str().into(), original.id.into()])).await?;
                    } else if let Some(sector_id) = sector_id {
                        new_stock.sector_weights.insert(sector_id, 100.0);
                        replace_stock_sectors(db, new_stock.id, &new_stock.sector_weights).await?;
                    }
                    known_stocks.push(new_stock);
                    created_stocks += 1;
                    sid
                }
            };

            used_sources.insert(stock_id);
            if broker_supplied_code {
                stock_catalog::remember_broker_name(db, &account_data.company, &h.name, stock_id).await?;
            }

            // 파일은 원본명, API는 티커로 들어와도 같은 계좌·통화의 잔고 ID를 이어 쓴다.
            if model::has_balance(h.quantity, h.market_value) {
                imported.insert(stock_id);
            }
            let root_id = effective_id(stock_id);
            let source_id = prior_source.map(|idx| known_stocks[idx].id);
            let existing_match = existing_holdings.iter()
                .filter(|ex| !matched_ids.contains(&ex.id) && ex.currency == h.currency
                    && (effective_id(ex.stock_id) == root_id || Some(ex.stock_id) == source_id))
                .min_by_key(|ex| (ex.stock_id != stock_id, effective_id(ex.stock_id) != root_id, ex.id));

            let stored_stock_id = existing_match.filter(|old| effective_id(old.stock_id) == stock_id)
                .map_or(stock_id, |old| old.stock_id);
            let matched = known_stocks.iter().find(|s| s.id == root_id);
            if known_stocks.iter().any(|s| s.id == stored_stock_id && s.asset_class == EQUITY) {
                let status = match decision.evidence {
                    "file_code" | "broker_code" | "manual" | "account" => "confirmed",
                    "conflict" => "conflict",
                    "unlink" => "blocked",
                    _ => "observed",
                };
                crate::stock_mappings::record(db, crate::stock_mappings::Observation {
                    account_id, stock_id: stored_stock_id, currency: &h.currency, name: h.name.trim(),
                    symbol: supplied_symbol.as_deref(), api: api_provider.is_some(), status, evidence: decision.evidence,
                    matched_symbol: matched.and_then(|s| s.symbol.as_deref()), conflict: decision.conflict.as_deref(),
                }, &ts).await?;
            }
            changes.push(preview::Change {
                action: if existing_match.is_some() { "update" } else { "insert" },
                name: h.name.clone(), file_symbol: supplied_symbol,
                matched_name: matched.map(|s| s.display_name.clone().unwrap_or_else(|| s.name.clone())),
                symbol: matched.and_then(|s| s.symbol.clone()), stock_id: root_id,
                currency: h.currency.clone(), quantity: h.quantity, market_value: h.market_value,
                previous_quantity: existing_match.and_then(|r| r.quantity),
                previous_value: existing_match.map(|r| r.market_value), duplicate: false,
                reason: decision.evidence, conflict: decision.conflict,
            });
            let holding_id = match existing_match {
                Some(old) => {
                    matched_ids.insert(old.id);
                    let active = holding::ActiveModel {
                        portfolio_id: Set(db.id),
                        id: Set(old.id),
                        stock_id: Set(stored_stock_id),
                        api_provider: Set(api_provider.map(str::to_owned)),
                        owner: Set(old.owner.clone()),
                        account_id: Set(Some(account_id)),
                        currency: Set(h.currency.clone()),
                        quantity: Set(h.quantity),
                        price: Set(h.price),
                        market_value: Set(h.market_value),
                        cost_basis: Set(h.cost_basis),
                        purchase_amount: Set(h.purchase_amount),
                        unrealized_gain: Set(h.unrealized_gain),
                        return_rate: Set(h.return_rate),
                        created_at: Set(old.created_at.clone()),
                        updated_at: Set(ts.clone()),
                    };
                    active.update(&db.conn).await?;
                    updated += 1;
                    holding_names.push(format!("{} (갱신)", h.name));
                    old.id
                }
                None => {
                    let active = holding::ActiveModel {
                        portfolio_id: Set(db.id),
                        id: Set(db.next_id(LocalId::Holding).await?),
                        stock_id: Set(stock_id),
                        api_provider: Set(api_provider.map(str::to_owned)),
                        owner: Set("가족".into()),
                        account_id: Set(Some(account_id)),
                        currency: Set(h.currency.clone()),
                        quantity: Set(h.quantity),
                        price: Set(h.price),
                        market_value: Set(h.market_value),
                        cost_basis: Set(h.cost_basis),
                        purchase_amount: Set(h.purchase_amount),
                        unrealized_gain: Set(h.unrealized_gain),
                        return_rate: Set(h.return_rate),
                        created_at: Set(ts.clone()),
                        updated_at: Set(ts.clone()),
                    };
                    let holding = active.insert(&db.conn).await?;
                    inserted += 1;
                    holding_names.push(format!("{} (신규)", h.name));
                    holding.id
                }
            };
            if h.price.is_some_and(|price| price.is_finite() && price > 0.0) {
                priced_holding_ids.push(holding_id);
            }
        }

        // 3. 덮어쓰기: 파일에 없는 기존 보유 행 삭제 (stocks 마스터 행은 유지되어 모니터링 상태로 남음)
        let mut deleted = 0;
        for old in &existing_holdings {
            let stock = known_stocks.iter().find(|s| s.id == old.stock_id);
            let stock = stock.and_then(|s| s.parent_id)
                .and_then(|parent| known_stocks.iter().find(|s| s.id == parent)).or(stock);
            if !matched_ids.contains(&old.id) && replace(old, stock) {
                holding::Entity::delete_by_id((db.id, old.id)).exec(&db.conn).await?;
                deleted += 1;
                let stock_name = stock.map(|s| s.name.as_str())
                    .unwrap_or("종목");
                changes.push(preview::Change {
                    action: "delete", name: stock_name.to_owned(), file_symbol: None, matched_name: None,
                    symbol: stock.and_then(|s| s.symbol.clone()), stock_id: effective_id(old.stock_id),
                    currency: old.currency.clone(), quantity: None, market_value: 0.,
                    previous_quantity: old.quantity, previous_value: Some(old.market_value),
                    reason: "absent", conflict: None, duplicate: false,
                });
                warnings.push(format!(
                    "{} (계좌 {}): 파일에 '{}' 잔고가 없습니다. 반영 시 잔고만 삭제하고 종목과 설정은 유지합니다.",
                    account_data.company, account_data.account_number, stock_name
                ));
            }
        }

        account::ActiveModel {
            portfolio_id: Set(db.id),
            id: Set(account_id),
            last_synced_at: Set(Some(
                file_time.unwrap_or_else(Utc::now).to_rfc3339_opts(SecondsFormat::Millis, true),
            )),
            ..Default::default()
        }
        .update(&db.conn)
        .await?;

        let duplicate_groups = preview::duplicates(&mut changes, &mut warnings, &account_data.account_number);
        summaries.push(ImportAccountSummary {
            changes,
            duplicate_groups,
            company: account_data.company.clone(),
            account_number: account_data.account_number.clone(),
            account_type: account_data.account_type.label().to_string(),
            inserted,
            updated,
            deleted,
            created_stocks,
            total: account_data.holdings.len(),
            holdings: holding_names,
        });
    }

    crate::ops::promote_held_stocks(db).await?;

    // 평가 기준일 갱신
    settings::ActiveModel {
        portfolio_id: Set(db.id),
        valuation_date: Set(Some(val_date.clone())),
        updated_at: Set(now()),
        ..Default::default()
    }
    .update(&db.conn)
    .await?;

    Ok(ImportResult {
        preview_id: None,
        dry_run: opts.dry_run,
        valuation_date: Some(val_date),
        broker_format: format.name().to_string(),
        accounts: summaries,
        unresolved_stocks: known_stocks.into_iter()
            .filter(|s| imported.contains(&s.id) && s.asset_class == EQUITY && s.symbol.is_none() && s.parent_id.is_none())
            .map(|s| s.name).collect(),
        warnings,
        priced_holding_ids,
    })
}

fn file_name_sync_time(file_name: Option<&str>) -> Option<DateTime<Utc>> {
    let name = file_name?.rsplit(['/', '\\']).next()?;
    let bytes = name.as_bytes();
    let date = bytes.windows(10).enumerate().find_map(|(start, candidate)| {
        let end = start + candidate.len();
        if !candidate[..4].iter().all(u8::is_ascii_digit)
            || candidate[4] != b'-'
            || !candidate[5..7].iter().all(u8::is_ascii_digit)
            || candidate[7] != b'-'
            || !candidate[8..].iter().all(u8::is_ascii_digit)
            || start.checked_sub(1).is_some_and(|i| bytes[i].is_ascii_digit())
            || bytes.get(end).is_some_and(u8::is_ascii_digit)
        {
            return None;
        }
        NaiveDate::parse_from_str(name.get(start..end)?, "%Y-%m-%d").ok()
    })?;
    let korea = FixedOffset::east_opt(9 * 3600)?;
    Some(date.and_hms_opt(0, 0, 0)?.and_local_timezone(korea).single()?.to_utc())
}

fn workbook_sync_time(properties: WorkbookProperties) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(properties.created.as_deref()?.trim())
        .ok()
        .map(|created| created.to_utc())
}

fn file_extension(path: &Path) -> String {
    path.extension().and_then(|ext| ext.to_str()).unwrap_or_default().to_ascii_lowercase()
}

pub fn is_import_file(path: &Path) -> bool {
    matches!(file_extension(path).as_str(), "xlsx" | "xls" | "csv")
}

/// 파일 경로에서 임포트 실행
pub async fn import_file(
    db: &PortfolioDb,
    path: &Path,
    opts: &ImportOptions<'_>,
) -> Result<ImportResult> {
    if !path.is_file() {
        bail!("파일을 찾을 수 없습니다: {}", path.display());
    }

    if file_extension(path) == "csv" {
        let bytes = tokio::fs::read(path).await.with_context(|| format!("CSV 파일 열기 실패: {}", path.display()))?;
        return import_with_parser(db, opts, SnapshotSource::AtApply, |usd_fx| parse_kb_csv(&bytes, usd_fx)).await;
    }

    let reader =
        open_workbook_auto(path).with_context(|| format!("엑셀 파일 열기 실패: {}", path.display()))?;
    import_with_parser(db, opts, SnapshotSource::AtApply, |usd_fx| {
        parse_workbook(reader, opts.account_number, opts.company, usd_fx)
    }).await
}

/// 메모리 바이트 버퍼에서 임포트 실행 (웹 업로드용)
pub async fn import_bytes(
    db: &PortfolioDb,
    bytes: Vec<u8>,
    file_name: Option<&str>,
    uploaded_at: DateTime<Utc>,
    opts: &ImportOptions<'_>,
) -> Result<ImportResult> {
    let named_time = file_name_sync_time(file_name);
    if file_name.is_some_and(|name| file_extension(Path::new(name)) == "csv") {
        let snapshot_source = SnapshotSource::Upload(named_time.unwrap_or(uploaded_at));
        return import_with_parser(db, opts, snapshot_source, |usd_fx| parse_kb_csv(&bytes, usd_fx)).await;
    }

    const OLE_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let cursor = Cursor::new(bytes);
    let mut reader = if cursor.get_ref().starts_with(&OLE_SIGNATURE) {
        Sheets::Xls(Xls::new(cursor).context("XLS 파일 파싱 실패")?)
    } else {
        Sheets::Xlsx(Xlsx::new(cursor).context("XLSX 파일 파싱 실패")?)
    };
    let file_time = named_time
        .or_else(|| reader.workbook_properties().ok().and_then(workbook_sync_time))
        .unwrap_or(uploaded_at);
    import_with_parser(db, opts, SnapshotSource::Upload(file_time), |usd_fx| {
        parse_workbook(reader, opts.account_number, opts.company, usd_fx)
    }).await
}

async fn import_with_parser(
    db: &PortfolioDb,
    opts: &ImportOptions<'_>,
    snapshot_source: SnapshotSource,
    parse: impl FnOnce(f64) -> Result<(BrokerFormat, Vec<ParsedAccountData>)>,
) -> Result<ImportResult> {
    let txn = db.begin_write().await?;
    let usd_fx = fx_rate::Entity::find_by_id((txn.id, "USD".to_string()))
        .one(&txn.conn)
        .await?
        .map(|r| r.rate)
        .or_else(|| opts.fx_rates.and_then(|rates| rates.get("USD")).copied())
        // 누락된 환율을 확인할 때만 파싱에 사용하며, 이 값은 DB에 등록하지 않는다.
        .unwrap_or(1363.66);

    let (format, accounts_data) = parse(usd_fx)?;

    let revision = if opts.dry_run || opts.preview_id.is_some() {
        Some(preview::revision(&txn, &accounts_data, opts.fx_rates).await?)
    } else {
        None
    };
    let mut result = apply_import(&txn, format, accounts_data, opts, snapshot_source).await?;
    if let Some(revision) = revision {
        let id = model::fingerprint(&(revision, &result.broker_format, &result.valuation_date, &result.accounts,
            &result.unresolved_stocks, &result.warnings))?;
        if opts.preview_id.is_some_and(|expected| expected != id) {
            txn.rollback().await?;
            return Err(StalePreview.into());
        }
        if opts.dry_run {
            result.preview_id = Some(id);
        }
    }
    if opts.dry_run {
        txn.rollback().await?;
    } else {
        txn.commit().await?;
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    mod identity_tests;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use crate::ops::{AccountInput, StockInput};

    fn sample_parsed(acc_num: &str, holdings: Vec<ParsedHolding>) -> Vec<ParsedAccountData> {
        vec![ParsedAccountData {
            company: "KB증권".into(),
            account_number: acc_num.into(),
            account_type: AccountType::General,
            holdings,
        }]
    }

    fn sample_nvda_holding(mv: f64) -> ParsedHolding {
        ParsedHolding {
            name: "엔비디아".into(),
            symbol: None, // KB증권처럼 티커가 없는 경우
            currency: "KRW".into(),
            quantity: Some(10.0),
            price: Some(mv / 10.0),
            market_value: mv,
            cost_basis: None,
            purchase_amount: None,
            unrealized_gain: None,
            return_rate: None,
            asset_class: Some("equity".into()),
            sector_name: None,
            strategy_tags: Vec::new(),
        }
    }

    #[tokio::test]
    async fn only_confirmed_broker_codes_publish_import_aliases() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::db::connect(&dir.path().join("alias.db")).await?;
        db.conn.execute_unprepared("INSERT INTO portfolios(id) VALUES (1)").await?;
        crate::portfolio_db::initialize(&db.conn, 1).await?;
        let other = PortfolioDb::new(db.conn.clone(), 1);
        let rows = sample_parsed("111", vec![ParsedHolding {
            name: "증권사 원본".into(), symbol: Some("COHR.K".into()), ..sample_nvda_holding(100.0)
        }]);
        let txn = db.begin_write().await?;
        apply_import(&txn, BrokerFormat::Kb, rows.clone(), &ImportOptions::default(), SnapshotSource::AtApply).await?;
        txn.commit().await?;
        let txn = other.begin().await?;
        assert!(matches!(stock_catalog::lookup(&txn, "KB증권", "증권사 원본", None).await?,
            stock_catalog::Match::Missing));
        txn.commit().await?;

        let txn = db.begin_write().await?;
        apply_import(&txn, BrokerFormat::Generic, rows.clone(), &ImportOptions::default(),
            SnapshotSource::BrokerApi("kb")).await?;
        // 같은 원본명의 공통 별칭이 있어도 증권사별로 확인된 코드가 우선한다.
        stock_catalog::confirm_listing(&txn.conn, "ABC", "증권사 원본", None).await?;
        txn.commit().await?;
        let mut without_code = rows;
        without_code[0].holdings[0].symbol = None;
        without_code[0].company = "kb증권".into();
        let txn = other.begin_write().await?;
        let result = apply_import(&txn, BrokerFormat::Kb, without_code,
            &ImportOptions::default(), SnapshotSource::AtApply).await?;
        assert!(result.unresolved_stocks.is_empty());
        txn.commit().await?;
        assert_eq!(model::load_stock(&other, 1).await?.unwrap().symbol.as_deref(), Some("COHR"));
        Ok(())
    }

    #[tokio::test]
    async fn confirmed_aliases_work_across_portfolios_without_sharing_personal_fields() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = crate::db::connect(&dir.path().join("catalog.db")).await?;
        for id in [1, 2] {
            owner.conn.execute_unprepared(&format!("INSERT INTO portfolios(id) VALUES ({id})")).await?;
            crate::portfolio_db::initialize(&owner.conn, id).await?;
        }
        let other = PortfolioDb::new(owner.conn.clone(), 1);
        let fresh = PortfolioDb::new(owner.conn.clone(), 2);
        let rows = sample_parsed("111", vec![ParsedHolding {
            name: "코히어런트".into(), ..sample_nvda_holding(100.0)
        }]);
        let import = |db: PortfolioDb, rows: Vec<ParsedAccountData>| async move {
            let txn = db.begin_write().await?;
            let result = apply_import(&txn, BrokerFormat::Kb, rows, &ImportOptions::default(), SnapshotSource::AtApply).await?;
            txn.commit().await?;
            Ok::<_, anyhow::Error>(result)
        };
        for db in [&owner, &other] {
            assert_eq!(import(db.clone(), rows.clone()).await?.unresolved_stocks, ["코히어런트"]);
        }
        let parent = crate::ops::upsert_stocks(&owner, vec![StockInput {
            name: Some("코히런트".into()), symbol: Some(Some("COHR.K".into())),
            asset_class: Some(EQUITY.into()), target_weight: Some(Some(7.0)), note: Some(Some("개인 메모".into())),
            ..Default::default()
        }]).await?.ids[0];
        let txn = owner.begin_write().await?;
        let master = stock_catalog::link(&txn, 1, Some(parent)).await?.unwrap();
        stock_catalog::share_source(&txn.conn, txn.id, 1, "코히어런트", master).await?;
        txn.commit().await?;
        let mut different = rows.clone();
        different[0].company = "다른 증권사".into();
        assert_eq!(import(fresh.clone(), different).await?.unresolved_stocks, ["코히어런트"]);
        let result = import(other.clone(), rows.clone()).await?;
        assert!(result.unresolved_stocks.is_empty());
        assert_eq!(result.accounts[0].created_stocks, 0);
        let position = model::load_stock(&other, 1).await?.unwrap();
        assert_eq!((position.symbol.as_deref(), position.target_weight, position.note), (Some("COHR"), None, None));
        assert!(position.sector_weights.is_empty());
        assert_eq!(model::load_holdings(&other).await?[0].id, 1);
        let txn = owner.begin_write().await?;
        stock_catalog::link(&txn, 1, None).await?;
        txn.commit().await?;
        assert_eq!(import(owner.clone(), rows.clone()).await?.unresolved_stocks, ["코히어런트"]);

        let txn = fresh.begin_write().await?;
        for symbol in ["GOOG", "GOOGL"] {
            stock_catalog::confirm_listing(&txn.conn, symbol, "알파벳", Some("NASDAQ")).await?;
        }
        txn.commit().await?;
        let mut ambiguous = rows;
        ambiguous[0].holdings[0].name = "알파벳".into();
        assert_eq!(import(fresh.clone(), ambiguous.clone()).await?.unresolved_stocks, ["알파벳"]);
        ambiguous[0].holdings[0].symbol = Some("GOOG".into());
        assert!(import(fresh.clone(), ambiguous).await?.unresolved_stocks.is_empty());
        assert_eq!(model::load_stock(&fresh, 2).await?.unwrap().symbol.as_deref(), Some("GOOG"));
        Ok(())
    }

    #[tokio::test]
    async fn broker_files_reuse_source_rows_and_keep_parent_links_across_ticker_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await?;
        let csv = concat!(
            "구분,계좌번호,종목명,구분,잔고수량,평가금액,티커\n",
            "외화주식,001-123-01,코히어런트,USD,2,300000,\n",
            "외화주식,001-123-01,마벨 테크놀로지 그룹,USD,1,150000,\n",
            "외화예수금,001-123-01,,USD,10,15000,USD\n",
        );
        let (_, data) = parse_kb_csv(csv.as_bytes(), 1500.0)?;
        assert!(data[0].holdings.iter().all(|h| h.symbol.is_none()));
        let rates = BTreeMap::from([("USD".to_owned(), 1500.0)]);
        let opts = ImportOptions { fx_rates: Some(&rates), ..Default::default() };
        let txn = db.begin_write().await?;
        let result = apply_import(&txn, BrokerFormat::Kb, data.clone(), &opts, SnapshotSource::AtApply).await?;
        assert_eq!(result.unresolved_stocks, ["코히어런트", "마벨 테크놀로지 그룹"]);
        txn.commit().await?;
        let sources = model::load_stocks(&db).await?;
        assert_eq!(sources.len(), 3);
        assert!(sources.iter().all(|s| s.symbol.is_none() && s.parent_id.is_none()));
        let initial = model::load_holdings(&db).await?;
        let parent = crate::ops::upsert_stocks(&db, vec![StockInput {
            name: Some("Coherent".into()), symbol: Some(Some("COHR".into())),
            asset_class: Some(EQUITY.into()), ..Default::default()
        }]).await?.ids[0];
        let txn = db.begin_write().await?;
        stock_catalog::save_source(&txn.conn, db.id, parent, None, None, Some("코히런트"), None).await?;
        stock_catalog::link(&txn, sources[0].id, Some(parent)).await?;
        txn.commit().await?;
        let with_codes = csv.replace("300000,", "300000,cohr.K").replace("150000,", "150000,MRVL");
        let (_, coded) = parse_kb_csv(with_codes.as_bytes(), 1500.0)?;
        assert_eq!(coded[0].holdings[0].symbol.as_deref(), Some("COHR.K"));
        for rows in [data.clone(), coded, data] {
            let txn = db.begin_write().await?;
            let result = apply_import(&txn, BrokerFormat::Kb, rows, &opts, SnapshotSource::AtApply).await?;
            txn.commit().await?;
            let acc = &result.accounts[0];
            assert_eq!((acc.updated, acc.inserted, acc.deleted, acc.created_stocks), (3, 0, 0, 0));
            let after = model::load_holdings(&db).await?;
            assert!(after.iter().zip(&initial).all(|(a,b)| a.id == b.id && a.stock_id == b.stock_id && a.account_id == b.account_id));
        }
        let raw = model::load_stock(&db, sources[0].id).await?.unwrap();
        assert_eq!((raw.name.as_str(), raw.symbol, raw.parent_id), ("코히어런트", None, Some(parent)));
        assert_eq!(model::load_stock(&db, sources[1].id).await?.unwrap().symbol.as_deref(), Some("MRVL"));
        let view = model::load_snapshot(&db).await?;
        assert_eq!(view.stocks.len(), 3);
        assert_eq!(view.stock(parent).unwrap().name, "코히런트");
        assert_eq!(view.holdings[0].stock_id, parent);
        Ok(())
    }

    #[test]
    fn optional_file_tickers_keep_codes_and_ignore_cash() -> Result<()> {
        let headers = ["계좌번호","계좌유형","종목명","평가금액","종목코드"].map(String::from);
        let rows = [
            ("삼성전자", Data::Int(5930)), ("신규 종목", Data::String("A0167A0".into())),
            ("예수금", Data::String("KRW".into())), ("미확인", Data::Empty),
        ].into_iter().map(|(name, code)| vec![Data::String("001".into()), Data::Empty,
            Data::String(name.into()), Data::Int(100), code]).collect::<Vec<_>>();
        let data = parse_samsung(&rows, &headers)?;
        let symbols: Vec<_> = data[0].holdings.iter().map(|h| h.symbol.as_deref()).collect();
        assert_eq!(symbols, [Some("005930"), Some("0167A0"), None, None]);
        let headers = ["계좌번호","잔고구분","종목명","평가금액","종목코드"].map(String::from);
        let rows = vec![vec![Data::String("001".into()), Data::String("해외주식".into()), Data::String("버크셔 B".into()),
            Data::Int(100), Data::String("BRK.B.NY".into())]];
        assert_eq!(parse_meritz(&rows, &headers, 1400.0)?[0].holdings[0].symbol.as_deref(), Some("BRK.B"));
        Ok(())
    }

    #[tokio::test]
    async fn unknown_product_names_and_cash_do_not_inherit_similar_tickers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await?;
        let entries = [
            ("USD", Some("USD"), "equity"),
            ("USD", None, "cash"),
            ("엔비디아 2배 레버리지 ETF", None, "equity"),
            ("바이오 Pharma", None, "equity"),
            ("ARM Holdings", None, "equity"),
            ("알파벳 C", None, "equity"),
            ("외화예수금", Some("USD"), "equity"),
        ];
        let rows = entries.into_iter().map(|(name, code, class)| ParsedHolding {
            name: name.into(), symbol: code.map(str::to_owned), asset_class: Some(class.into()),
            ..sample_nvda_holding(100.0)
        }).collect();
        let txn = db.begin_write().await?;
        let result = apply_import(&txn, BrokerFormat::Generic, sample_parsed("111", rows),
            &ImportOptions::default(), SnapshotSource::AtApply).await?;
        txn.commit().await?;
        assert_eq!(result.unresolved_stocks, ["엔비디아 2배 레버리지 ETF", "바이오 Pharma"]);
        let stocks = model::load_stocks(&db).await?;
        assert_eq!(stocks.len(), entries.len());
        assert_eq!(stocks[1].asset_class, "cash");
        assert_eq!(stocks[1].symbol, None);
        assert_eq!(stocks[4].symbol.as_deref(), Some("ARM"));
        assert_eq!(stocks[5].symbol.as_deref(), Some("GOOG"));
        assert_eq!(stocks[6].asset_class, "cash");
        assert_eq!(stocks[6].symbol, None);
        Ok(())
    }

    #[tokio::test]
    async fn import_never_guesses_between_same_name_share_classes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await?;
        let rows = [Some("GOOG"), Some("GOOGL"), None].map(|code| ParsedHolding {
            name: "알파벳".into(), symbol: code.map(str::to_owned), ..sample_nvda_holding(100.0)
        });
        let txn = db.begin_write().await?;
        apply_import(&txn, BrokerFormat::Generic, sample_parsed("111", rows.into()),
            &ImportOptions::default(), SnapshotSource::AtApply).await?;
        txn.commit().await?;
        let stocks = model::load_stocks(&db).await?;
        assert_eq!(stocks.len(), 3);
        assert_eq!(stocks[0].symbol.as_deref(), Some("GOOG"));
        assert_eq!(stocks[1].symbol.as_deref(), Some("GOOGL"));
        assert!(stocks[2].symbol.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn kb_csv_reads_korean_text_and_keeps_account_numbers() {
        let csv = concat!(
            "구분,계좌번호,종목명,구분,평가손익,손익률,잔고수량,매입단가,매입금액,평가금액,대출금액,평가비중,인터넷뱅킹\r\n",
            "외화주식,001-123-01,\"테스트, 주식\",USD,15000,11.11,2,45,135000,\"150,000\",0,50,\r\n",
            "외화예수금,001-123-01,,USD,0,0,10,0,0,15000,0,50,\r\n",
        );
        let (cp949, _, errors) = encoding_rs::EUC_KR.encode(csv);
        assert!(!errors);
        let (format, accounts) = parse_kb_csv(format!("\u{feff}{csv}").as_bytes(), 1400.0).unwrap();
        assert_eq!(format, BrokerFormat::Kb);
        assert_eq!(accounts[0].holdings[0].market_value, 100.0);

        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await.unwrap();
        let rates = BTreeMap::from([("USD".to_owned(), 1500.0)]);
        let opts = ImportOptions { fx_rates: Some(&rates), ..Default::default() };
        let result = import_bytes(&db, cp949.into_owned(), Some("kb-2025-12-18.CSV"), Utc::now(), &opts)
            .await.unwrap();
        assert_eq!(result.broker_format, "KB증권");
        let accounts = model::load_accounts(&db).await.unwrap();
        assert_eq!(accounts[0].account_number, "001-123-01");
        assert_eq!(accounts[0].last_synced_at.as_deref(), Some("2025-12-17T15:00:00.000Z"));
        let stocks = model::load_stocks(&db).await.unwrap();
        assert!(stocks.iter().any(|stock| stock.name == "테스트, 주식"));
    }

    #[tokio::test]
    async fn mirae_xls_preserves_native_currencies_and_security_codes() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await.unwrap();
        let rates = BTreeMap::from([("USD".to_owned(), 1500.0), ("JPY".to_owned(), 9.0)]);
        let opts = ImportOptions {
            account_number: Some("999-01"),
            fx_rates: Some(&rates),
            ..Default::default()
        };
        let bytes = include_bytes!("../tests/fixtures/mirae_holdings.xls");
        let result = import_bytes(&db, bytes.to_vec(), Some("mirae.xls"), Utc::now(), &opts).await.unwrap();
        assert_eq!(result.broker_format, "미래에셋증권");
        assert_eq!(result.accounts[0].account_number, "999-01");
        assert_eq!(result.accounts[0].total, 4);

        let stocks = model::load_stocks(&db).await.unwrap();
        let holdings = model::load_holdings(&db).await.unwrap();
        for (name, symbol, currency, asset_class, quantity, market_value) in [
            ("일본엔(100)", None, "JPY", "cash", 15_000.0, 15_000.0),
            ("원화 RP", None, "KRW", "cash", 50_000.0, 50_200.0),
            ("채권 ETF", Some("2621.T"), "JPY", "bond", 2.0, 2_000.0),
            ("알파벳 C", Some("GOOG"), "USD", "equity", 0.25, 50.0),
        ] {
            let stock = stocks.iter().find(|stock| stock.name == name).unwrap();
            let holding = holdings.iter().find(|holding| holding.stock_id == stock.id).unwrap();
            assert_eq!(stock.symbol.as_deref(), symbol, "{name}");
            assert_eq!(stock.asset_class, asset_class, "{name}");
            assert_eq!(holding.currency, currency, "{name}");
            assert_eq!(holding.quantity, Some(quantity), "{name}");
            assert_eq!(holding.market_value, market_value, "{name}");
        }
    }

    #[tokio::test]
    async fn imported_family_classification_needs_a_nonzero_balance_in_any_account() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await.unwrap();
        let txn = db.begin_write().await.unwrap();
        let active = stock::ActiveModel {
            family_only: Set(true),
            asset_class: Set(EQUITY.into()),
            target_weight: Set(Some(15.0)),
            ..Default::default()
        };
        let id = stock_catalog::save(&txn, None, active, "엔비디아", Some("NVDA"), None).await.unwrap();
        txn.commit().await.unwrap();

        // 첫 계좌에는 빈 잔고가 남아 있고 두 번째 계좌에 나중에 평가액만 들어온다.
        for (account, quantity, value, family_only) in [
            ("111", Some(0.0), 0.0, true),
            ("222", Some(1e-9), -1e-9, true),
            ("222", None, -1.0, false),
        ] {
            let row = ParsedHolding { quantity, price: None, ..sample_nvda_holding(value) };
            let txn = db.begin_write().await.unwrap();
            apply_import(&txn, BrokerFormat::Kb, sample_parsed(account, vec![row]),
                &ImportOptions::default(), SnapshotSource::AtApply).await.unwrap();
            txn.commit().await.unwrap();
            let stock = model::load_stock(&db, id).await.unwrap().unwrap();
            assert_eq!(stock.family_only, family_only);
            assert_eq!(stock.target_weight, Some(15.0));
        }
        assert_eq!(model::load_holdings(&db).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn path_import_uses_apply_time_for_an_older_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await.unwrap();
        let workbook = include_bytes!("../tests/fixtures/multi_currency_holdings.xlsx");
        let rates = BTreeMap::from([("USD".to_owned(), 1400.0), ("JPY".to_owned(), 9.0)]);
        let opts = ImportOptions {
            fx_rates: Some(&rates),
            ..Default::default()
        };
        import_bytes(&db, workbook.to_vec(), Some("holdings-2025-12-18.xlsx"), Utc::now(), &opts)
            .await.unwrap();

        let path = dir.path().join("holdings-2025-12-17.xlsx");
        std::fs::write(&path, workbook).unwrap();
        let before_import = Utc::now().timestamp_millis();
        let result = import_file(&db, &path, &opts).await.unwrap();
        let after_import = Utc::now().timestamp_millis();
        assert_eq!(result.accounts[0].updated, 2);

        let accounts = crate::model::load_accounts(&db).await.unwrap();
        let synced_at = DateTime::parse_from_rfc3339(accounts[0].last_synced_at.as_deref().unwrap())
            .unwrap()
            .timestamp_millis();
        assert!((before_import..=after_import).contains(&synced_at));
    }

    #[tokio::test]
    async fn apply_import_enforces_account_guard_dry_run_and_preserves_stocks() {
        static CTR: AtomicUsize = AtomicUsize::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("stock_portfolio_xlsx_test_{}_{n}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = crate::db::connect(&path).await.unwrap();

        // 사전 등록된 모니터링 종목 NVIDIA (NVDA), 미보유 상태
        let st = crate::ops::upsert_stocks(
            &db,
            vec![StockInput {
                name: Some("NVIDIA".into()),
                symbol: Some(Some("NVDA".into())),
                asset_class: Some("equity".into()),
                target_weight: Some(Some(15.0)),
                note: Some(Some("사전 모니터링 메모".into())),
                ..Default::default()
            }],
        )
        .await
        .unwrap();
        let nvda_id = st.ids[0];

        // 1) allow_new_account = false 이면 미등록 계좌 거부
        let err = {
            let txn = db.begin().await.unwrap();
            let opts = ImportOptions {
                allow_new_account: false,
                dry_run: false,
                valuation_date: Some("2026-12-01"),
                ..Default::default()
            };
            apply_import(&txn, BrokerFormat::Kb, sample_parsed("111-222", vec![sample_nvda_holding(1_000_000.0)]), &opts, SnapshotSource::AtApply).await
        }
        .unwrap_err();
        assert!(err.to_string().contains("등록되지 않은 계좌"));

        // 2) 계좌 사전 등록
        crate::ops::upsert_accounts(
            &db,
            vec![AccountInput {
                company: Some("KB증권".into()),
                account_number: Some("111-222".into()),
                account_type: Some("general".into()),
                ..Default::default()
            }],
        )
        .await
        .unwrap();

        // 3) dry_run = true: 미리보기 결과는 반환하지만 롤백되어 DB 변경 없음
        let preview = {
            let txn = db.begin().await.unwrap();
            let opts = ImportOptions {
                allow_new_account: false,
                dry_run: true,
                valuation_date: Some("2026-12-01"),
                ..Default::default()
            };
            let res = apply_import(&txn, BrokerFormat::Kb, sample_parsed("111-222", vec![sample_nvda_holding(1_000_000.0)]), &opts, SnapshotSource::AtApply)
                .await
                .unwrap();
            txn.rollback().await.unwrap();
            res
        };
        assert!(preview.dry_run);
        assert_eq!(preview.accounts[0].inserted, 1);
        assert_eq!(preview.accounts[0].created_stocks, 0); // 기존 NVDA와 매칭됨
        assert_eq!(crate::model::load_holdings(&db).await.unwrap().len(), 0);
        assert!(crate::model::load_accounts(&db).await.unwrap()[0].last_synced_at.is_none());

        // 4) 실제 반영: 기존 모니터링 종목(NVDA)에 연결되고 valuation_date가 갱신됨
        {
            let txn = db.begin().await.unwrap();
            let opts = ImportOptions {
                allow_new_account: false,
                dry_run: false,
                valuation_date: Some("2026-12-01"),
                ..Default::default()
            };
            let res = apply_import(&txn, BrokerFormat::Kb, sample_parsed("111-222", vec![sample_nvda_holding(1_000_000.0)]), &opts, SnapshotSource::AtApply)
                .await
                .unwrap();
            txn.commit().await.unwrap();
            assert_eq!(res.accounts[0].inserted, 1);
            assert_eq!(res.accounts[0].created_stocks, 0);
        }
        let holdings = crate::model::load_holdings(&db).await.unwrap();
        assert_eq!(holdings.len(), 1);
        assert_eq!(holdings[0].stock_id, nvda_id);
        assert_eq!(crate::model::load_settings(&db).await.unwrap().valuation_date.as_deref(), Some("2026-12-01"));

        // 5) 빈 파일로 재임포트(전량 매도) → holdings 삭제, 하지만 stocks(NVDA)와 목표·메모는 보존!
        {
            let txn = db.begin().await.unwrap();
            let opts = ImportOptions {
                allow_new_account: false,
                dry_run: false,
                valuation_date: Some("2026-12-02"),
                ..Default::default()
            };
            let res = apply_import(&txn, BrokerFormat::Kb, sample_parsed("111-222", vec![]), &opts, SnapshotSource::AtApply)
                .await
                .unwrap();
            txn.commit().await.unwrap();
            assert_eq!(res.accounts[0].deleted, 1);
        }
        assert_eq!(crate::model::load_holdings(&db).await.unwrap().len(), 0);
        let kept = crate::model::load_stock(&db, nvda_id).await.unwrap().expect("stocks 행 유지");
        assert_eq!(kept.target_weight, Some(15.0));
        assert_eq!(kept.note.as_deref(), Some("사전 모니터링 메모"));

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
