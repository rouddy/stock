//! 계좌별 원본과 잔고 ID를 함께 검증한다.
use super::*;
use crate::entity::stock_mapping;

fn file(account: &str, name: &str, symbol: Option<&str>) -> ParsedAccountData {
    sample_parsed(
        account,
        vec![ParsedHolding {
            name: name.into(),
            symbol: symbol.map(str::to_owned),
            ..sample_nvda_holding(100.)
        }],
    )
    .remove(0)
}

async fn upload(db: &PortfolioDb, data: Vec<ParsedAccountData>) -> Result<ImportResult> {
    let txn = db.begin_write().await?;
    let result = apply_import(
        &txn,
        BrokerFormat::Kb,
        data,
        &ImportOptions::default(),
        SnapshotSource::AtApply,
    )
    .await?;
    txn.commit().await?;
    Ok(result)
}

#[tokio::test]
async fn s01_reordered_file_codes_retain_each_linked_source_and_balance() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("sources.db")).await?;
    crate::ops::upsert_stocks(
        &db,
        vec![StockInput {
            name: Some("대표".into()),
            symbol: Some(Some("COHR".into())),
            asset_class: Some(EQUITY.into()),
            ..Default::default()
        }],
    )
    .await?;
    let mut rows = [("첫 원본", 100.), ("둘째 원본", 200.)].map(|(name, value)| ParsedHolding {
        name: name.into(),
        ..sample_nvda_holding(value)
    });
    upload(&db, sample_parsed("111", rows.to_vec())).await?;
    let txn = db.begin_write().await?;
    for id in [2, 3] {
        stock_catalog::link(&txn, id, Some(1)).await?;
    }
    txn.commit().await?;
    rows.reverse();
    for code in [Some("COHR.K"), None] {
        for h in &mut rows {
            h.symbol = code.map(str::to_owned);
        }
        let result = upload(&db, sample_parsed("111", rows.to_vec())).await?;
        assert_eq!(
            (result.accounts[0].updated, result.accounts[0].deleted),
            (2, 0)
        );
        for (id, value) in [(1, 100.), (2, 200.)] {
            let row = model::load_holding(&db, id).await?.unwrap();
            assert_eq!((row.stock_id, row.market_value), (id + 1, value));
        }
    }
    let txn = db.begin_write().await?;
    stock_catalog::link(&txn, 3, None).await?;
    txn.commit().await?;
    let snap = model::load_snapshot(&db).await?;
    assert!(
        snap.holdings
            .iter()
            .any(|r| r.stock_id == 3 && r.market_value == 200.)
    );
    assert!(
        snap.holdings
            .iter()
            .any(|r| r.stock_id == 1 && r.market_value == 100.)
    );
    Ok(())
}

#[tokio::test]
async fn s04_account_remembers_multiple_file_names_with_or_without_symbol() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("alternating.db")).await?;
    crate::ops::upsert_stocks(
        &db,
        vec![StockInput {
            name: Some("코히런트".into()),
            symbol: Some(Some("COHR".into())),
            asset_class: Some(EQUITY.into()),
            target_weight: Some(Some(12.)),
            note: Some(Some("유지".into())),
            ..Default::default()
        }],
    )
    .await?;
    for (name, code) in [
        ("코히어런트", Some("cohr.K")),
        ("코히어런트", None),
        ("Coherent Inc", Some("COHR")),
        ("Coherent Inc", None),
        ("코히어런트", None),
        ("코히어런트", Some("COHR.K")),
    ] {
        let result = upload(&db, vec![file("111", name, code)]).await?;
        assert_eq!(result.accounts[0].created_stocks, 0);
        assert_eq!(result.accounts[0].deleted, 0);
        let view = model::load_snapshot(&db).await?;
        assert_eq!(view.stocks.len(), 1);
        assert_eq!((view.holdings[0].id, view.holdings[0].stock_id), (1, 1));
        assert_eq!(
            (
                view.stocks[0].name.as_str(),
                view.stocks[0].target_weight,
                view.stocks[0].note.as_deref()
            ),
            ("코히런트", Some(12.), Some("유지"))
        );
    }
    let records = stock_mapping::Entity::find().all(&db.conn).await?;
    assert_eq!(records.len(), 4);
    assert!(
        records
            .iter()
            .any(|r| r.raw_symbol == "COHR.K" && r.market.as_deref() == Some("NYSE"))
    );
    let result = upload(&db, vec![file("222", "코히어런트", None)]).await?;
    assert_eq!(result.unresolved_stocks, ["코히어런트"]);
    Ok(())
}

#[tokio::test]
async fn s05_homonyms_are_isolated_by_account_even_during_one_upload() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("two-accounts.db")).await?;
    for _ in 0..2 {
        upload(
            &db,
            vec![
                file("111", "가상동명주", None),
                file("222", "가상동명주", None),
            ],
        )
        .await?;
        let snapshot = model::load_snapshot(&db).await?;
        assert_eq!(snapshot.stocks.len(), 2);
        assert_ne!(snapshot.holdings[0].stock_id, snapshot.holdings[1].stock_id);
    }
    // 수기 입력과 MCP에서도 우연히 먼저 조회된 계좌의 행에 덮어쓰지 않는다.
    for code in [None, Some("GAMMA")] {
        let change = crate::ops::upsert_stocks(
            &db,
            vec![StockInput {
                name: Some("가상동명주".into()),
                symbol: code.map(|s| Some(s.into())),
                note: Some(Some("잘못된 수정".into())),
                ..Default::default()
            }],
        )
        .await;
        assert!(change.is_err());
        let add = crate::ops::upsert_holdings(
            &db,
            vec![crate::ops::HoldingInput {
                name: Some("가상동명주".into()),
                symbol: code.map(|s| Some(s.into())),
                market_value: Some(10.),
                ..Default::default()
            }],
        )
        .await;
        assert!(add.is_err());
    }
    upload(&db, vec![file("222", "가상동명주", Some("BETA"))]).await?;
    assert!(model::load_stock(&db, 1).await?.unwrap().symbol.is_none());
    assert_eq!(
        model::load_stock(&db, 2).await?.unwrap().symbol.as_deref(),
        Some("BETA")
    );
    upload(&db, vec![file("111", "가상동명주", Some("ALFA"))]).await?;
    upload(
        &db,
        vec![
            file("222", "가상동명주", None),
            file("111", "가상동명주", None),
        ],
    )
    .await?;
    let snapshot = model::load_snapshot(&db).await?;
    assert_eq!(snapshot.stocks.len(), 2);
    for row in snapshot.holdings {
        assert_eq!(row.account_id, Some(row.stock_id));
        assert_eq!(row.id, row.stock_id);
    }
    Ok(())
}

#[tokio::test]
async fn s05_only_requested_account_splits_from_legacy_shared_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("legacy.db")).await?;
    upload(&db, vec![file("111", "동명", None)]).await?;
    db.conn.execute_unprepared(
        "INSERT INTO portfolio_accounts(portfolio_id,id,company,account_number,account_type)
           VALUES(0,2,'KB증권','222','general');
         INSERT INTO portfolio_holdings(portfolio_id,id,account_id,stock_id,currency,quantity,market_value)
           VALUES (0,2,2,1,'KRW',3,300);
         UPDATE portfolios SET holding_seq=2,account_seq=2;
         UPDATE portfolio_stocks SET target_weight=7,note='유지' WHERE id=1;
         INSERT INTO portfolio_stock_mappings(portfolio_id,account_id,stock_id,currency,raw_name,source,status,evidence,last_seen_at)
           VALUES (0,2,1,'KRW','동명','legacy','observed','legacy','2026-01-01')"
    ).await?;
    let result = upload(&db, vec![file("222", "동명", Some("ALFA"))]).await?;
    assert!(result.warnings.iter().any(|w| w.contains("분리")));
    let snap = model::load_snapshot(&db).await?;
    assert_eq!(snap.holdings.len(), 2);
    let original = snap.stock(1).unwrap();
    assert_eq!(
        (
            original.symbol.as_deref(),
            original.target_weight,
            original.note.as_deref()
        ),
        (None, Some(7.), Some("유지"))
    );
    assert_eq!(snap.stock(2).unwrap().symbol.as_deref(), Some("ALFA"));
    assert_eq!(snap.stock(2).unwrap().note.as_deref(), Some("유지"));
    assert!(snap.stock(2).unwrap().target_weight.is_none());
    assert_eq!(
        snap.holdings.iter().find(|h| h.id == 2).unwrap().stock_id,
        2
    );
    upload(&db, vec![file("222", "동명", None)]).await?;
    let records = stock_mapping::Entity::find().all(&db.conn).await?;
    assert!(records.iter().all(|r| r.account_id == r.stock_id));
    Ok(())
}

#[tokio::test]
async fn s06_bare_alphabet_is_not_a_share_class_even_without_shared_aliases() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("share-class.db")).await?;
    let result = upload(
        &db,
        vec![
            file("111", "알파벳", None),
            file("222", "알파벳 A", None),
            file("333", "알파벳 C", None),
        ],
    )
    .await?;
    assert_eq!(result.unresolved_stocks, ["알파벳"]);
    assert!(result.accounts[0].changes[0].conflict.is_some());
    assert_eq!(
        result.accounts[1].changes[0].symbol.as_deref(),
        Some("GOOGL")
    );
    assert_eq!(
        result.accounts[2].changes[0].symbol.as_deref(),
        Some("GOOG")
    );
    Ok(())
}

#[tokio::test]
async fn s06_automatic_alias_checks_market_currency_but_keeps_won_valuations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("currency.db")).await?;
    let txn = db.begin_write().await?;
    stock_catalog::confirm_listing(&txn.conn, "012345", "공통표기", Some("KOSPI")).await?;
    stock_catalog::confirm_listing(&txn.conn, "OTHR", "해외평가", Some("NASDAQ")).await?;
    txn.conn
        .execute_unprepared(
            "INSERT INTO portfolio_fx_rates(portfolio_id,currency,rate) VALUES (0,'USD',1500)",
        )
        .await?;
    txn.commit().await?;
    let mut foreign = file("111", "공통표기", None);
    foreign.holdings[0].currency = "USD".into();
    let result = upload(&db, vec![foreign, file("222", "해외평가", None)]).await?;
    assert_eq!(result.unresolved_stocks, ["공통표기"]);
    assert!(
        result.accounts[0].changes[0]
            .conflict
            .as_ref()
            .unwrap()
            .contains("통화")
    );
    assert_eq!(
        result.accounts[1].changes[0].symbol.as_deref(),
        Some("OTHR")
    );
    Ok(())
}

#[tokio::test]
async fn s06_explicit_alias_conflicts_and_share_class_ambiguity_need_review() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("conflict.db")).await?;
    let txn = db.begin_write().await?;
    for (name, code) in [("마벨", "MRVL"), ("알파벳", "GOOG"), ("알파벳", "GOOGL")] {
        stock_catalog::confirm_listing(&txn.conn, code, name, None).await?;
    }
    txn.commit().await?;
    let first = upload(
        &db,
        vec![
            file("111", "마벨", Some("GARB")),
            file("222", "알파벳", None),
        ],
    )
    .await?;
    assert_eq!(first.unresolved_stocks.len(), 2);
    assert_eq!(first.warnings.len(), 2);
    assert!(
        model::load_stocks(&db)
            .await?
            .iter()
            .all(|s| s.symbol.is_none())
    );
    let corrected = upload(
        &db,
        vec![
            file("111", "마벨", Some("MRVL")),
            file("222", "알파벳", Some("GOOGL")),
        ],
    )
    .await?;
    assert!(corrected.unresolved_stocks.is_empty());
    assert!(
        corrected
            .accounts
            .iter()
            .all(|a| a.updated == 1 && a.created_stocks == 0)
    );
    Ok(())
}

#[test]
fn s12_domestic_digits_are_repaired_without_modifying_foreign_numbers() {
    for cell in [
        Data::Int(5930),
        Data::String("5930".into()),
        Data::String("A005930".into()),
        Data::String("005930".into()),
    ] {
        assert_eq!(
            file_symbol(&[cell], Some(0), true).as_deref(),
            Some("005930")
        );
    }
    assert_eq!(
        file_symbol(&[Data::String("5930".into())], Some(0), false).as_deref(),
        Some("5930")
    );
}

#[tokio::test]
async fn s11_missing_quantity_keeps_the_value_but_hides_the_group_quantity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("partial.db")).await?;
    let mut data = file("111", "총수량 확인", Some("XYZA"));
    let mut partial = data.holdings[0].clone();
    partial.quantity = None;
    partial.price = None;
    partial.market_value = 70.;
    data.holdings.push(partial);
    let summary = upload(&db, vec![data]).await?;
    let group = &summary.accounts[0].duplicate_groups[0];
    assert_eq!(
        (group.quantity, group.market_value, group.rows),
        (None, 170., 2)
    );
    assert_eq!(model::load_holdings(&db).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn s11_preview_detects_removal_split_rows_and_intervening_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = crate::db::connect(&dir.path().join("preview.db")).await?;
    let input = async |lines: &str, opts: ImportOptions<'_>| {
        let bytes =
            format!("구분,계좌번호,종목명,구분,잔고수량,평가금액,티커\n{lines}").into_bytes();
        let db = &db;
        import_bytes(db, bytes, Some("kb-2026-12-28.csv"), Utc::now(), &opts).await
    };
    let before =
        "주식,100-01,기존종목,KRW,1,30000,123456\n주식,100-01,남는주식,KRW,1,12000,543210\n";
    let after =
        "주식,100-01,남는주식,KRW,2,24000,543210\n주식,100-01,다른표기,KRW,3,36000,543210\n";
    input(before, ImportOptions::default()).await?;
    let dry = ImportOptions {
        dry_run: true,
        ..Default::default()
    };
    let preview = input(after, dry.clone()).await?;
    let a = &preview.accounts[0];
    assert_eq!((a.inserted, a.updated, a.deleted), (1, 1, 1));
    assert_eq!(a.changes.iter().filter(|c| c.duplicate).count(), 2);
    assert_eq!(a.duplicate_groups.len(), 1);
    let group = &a.duplicate_groups[0];
    assert_eq!(
        (group.quantity, group.market_value, group.rows),
        (Some(5.), 60000., 2)
    );
    let removed = a.changes.iter().find(|c| c.action == "delete").unwrap();
    assert_eq!(
        (removed.previous_quantity, removed.previous_value),
        (Some(1.), Some(30000.))
    );
    assert_eq!(model::load_holdings(&db).await?.len(), 2);
    let confirm = ImportOptions {
        preview_id: preview.preview_id.as_deref(),
        ..Default::default()
    };
    assert!(
        input(before, confirm.clone())
            .await
            .unwrap_err()
            .is::<StalePreview>()
    );
    crate::ops::upsert_stocks(
        &db,
        vec![StockInput {
            id: Some(1),
            note: Some(Some("수정 중".into())),
            ..Default::default()
        }],
    )
    .await?;
    assert!(
        input(after, confirm)
            .await
            .unwrap_err()
            .is::<StalePreview>()
    );
    assert_eq!(
        model::load_holdings(&db)
            .await?
            .iter()
            .map(|h| h.market_value)
            .sum::<f64>(),
        42000.
    );
    let fresh = input(after, dry).await?;
    input(
        after,
        ImportOptions {
            preview_id: fresh.preview_id.as_deref(),
            ..Default::default()
        },
    )
    .await?;
    let balances = model::load_holdings(&db).await?;
    assert_eq!(balances.iter().map(|h| h.market_value).sum::<f64>(), 60000.);
    assert!(balances.iter().all(|h| h.stock_id == 2));
    Ok(())
}
