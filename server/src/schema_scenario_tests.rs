//! 실제 XLSX 파일과 HTTP 진입점으로 종목 식별 시나리오를 검증한다. 시세 서버의 응답만 고정한다.
use super::*;
use crate::research::TEST_MARKET;

const COHR: &[u8] = include_bytes!("../tests/fixtures/kb_cohr.xlsx");
const CODE: &[u8] = include_bytes!("../tests/fixtures/kb_cohr_code.xlsx");
const MRVL: &[u8] = include_bytes!("../tests/fixtures/kb_marvell.xlsx");
const CASES: &[u8] = include_bytes!("../tests/fixtures/kb_unresolved_four.xlsx");
const DIGITS: &[u8] = include_bytes!("../tests/fixtures/kb_numeric.xlsx");

fn quote_stub(url: &str) -> anyhow::Result<Vec<u8>> {
    let url = reqwest::Url::parse(url)?;
    let rows = [
        ("MRVL", "MRVL.O", "마벨 테크놀로지", "NASDAQ", "나스닥"),
        ("COHR", "COHR.K", "코히런트", "NYSE", "뉴욕"),
    ];
    let data = if url.path().ends_with("autoComplete") {
        let query = url.query_pairs().find(|(k, _)| k == "query").unwrap().1;
        let items = rows
            .iter()
            .filter(|(code, _, name, _, _)| {
                name.contains(query.as_ref()) || code.eq_ignore_ascii_case(&query)
            })
            .map(|(code, raw, name, exchange, market)| {
                json!({"name":name,"code":code,"reutersCode":raw,"typeCode":exchange,
                "typeName":market,"stockEndType":"stock"})
            })
            .collect::<Vec<_>>();
        json!({"result":{"items":items}})
    } else if url.path().contains("/realtime/") {
        let data = rows
            .iter()
            .filter(|(_, raw, _, _, _)| url.as_str().contains(raw))
            .map(|(_, raw, name, _, market)| {
                json!({"stockName":name,"reutersCode":raw,"stockExchangeType":{"nameKor":market},
                "currencyType":{"code":"USD"},"closePriceRaw":100})
            })
            .collect::<Vec<_>>();
        json!({"datas":data})
    } else if url.path().ends_with("/basic") {
        let (code, raw, name, exchange, market) = rows
            .iter()
            .find(|(_, raw, _, _, _)| url.path().contains(raw))
            .unwrap();
        json!({"stockName":name,"symbolCode":code,"stockExchangeName":exchange,"stockExchangeType":{"nameKor":market},
            "reutersCode":raw,"stockEndType":"stock","tradeStopType":{"name":"TRADING"}})
    } else {
        anyhow::bail!("예상하지 않은 외부 요청 {url}")
    };
    Ok(serde_json::to_vec(&data)?)
}

async fn get(client: &Client, who: &Session, path: &str) -> Value {
    let res = client
        .get(path.to_string())
        .cookie(who.clone())
        .dispatch()
        .await;
    assert_eq!(res.status(), Status::Ok, "{path}");
    res.into_json().await.unwrap()
}

async fn upload(client: &Client, who: &Session, xlsx: &[u8], preview_id: Option<&str>) -> Value {
    let mut form = Vec::new();
    for (key, value) in [
        ("fx_rates", r#"{"USD":1500}"#),
        (
            "dry_run",
            if preview_id.is_some() {
                "false"
            } else {
                "true"
            },
        ),
        ("preview_id", preview_id.unwrap_or("")),
    ] {
        if !value.is_empty() {
            form.extend_from_slice(format!("--boundary\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n").as_bytes());
        }
    }
    form.extend_from_slice(b"--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"kb-2026-12-28.xlsx\"\r\nContent-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n");
    form.extend_from_slice(xlsx);
    form.extend_from_slice(b"\r\n--boundary--\r\n");
    let res = client
        .post("/api/import-xlsx")
        .cookie(who.clone())
        .header(ContentType::new("multipart", "form-data").with_params(("boundary", "boundary")))
        .body(form)
        .dispatch()
        .await;
    let status = res.status();
    let body = res.into_string().await.unwrap();
    assert_eq!(status, Status::Ok, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn sync_file(client: &Client, who: &Session, xlsx: &[u8]) -> Value {
    let before = dashboard(client, who, "personal").await;
    let preview = upload(client, who, xlsx, None).await;
    assert_eq!(
        dashboard(client, who, "personal").await,
        before,
        "미리보기에 원장이 바뀌었음"
    );
    let token = preview["preview_id"].as_str().unwrap();
    let confirmed = upload(client, who, xlsx, Some(token)).await;
    assert_eq!(confirmed["accounts"], preview["accounts"]);
    assert_eq!(confirmed["unresolved_stocks"], preview["unresolved_stocks"]);
    confirmed
}

fn by_id(rows: &Value, id: i64) -> &Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap()
}

// 화면 조회는 대표 ID를 반환하므로 실제 저장된 잔고·원본·확인 기록도 따로 대조한다.
#[derive(Debug, PartialEq, sea_orm::FromQueryResult)]
struct StoredPosition {
    holding_id: i64,
    stock_id: i64,
    raw_name: String,
    raw_symbol: String,
    status: String,
    direct: Option<String>,
    linked: Option<String>,
}

async fn stored(client: &Client, user: &Session) -> Vec<StoredPosition> {
    use sea_orm::FromQueryResult;
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let id = session_info(client, user).await["user"]["id"]
        .as_i64()
        .unwrap();
    StoredPosition::find_by_statement(auth::sql(db,
        "SELECT h.id AS holding_id,h.stock_id,r.raw_name,r.raw_symbol,r.status,
                m.symbol AS direct,p.symbol AS linked
         FROM portfolio_holdings h
         JOIN portfolio_stock_mappings r ON r.portfolio_id=h.portfolio_id AND r.account_id=h.account_id
             AND r.stock_id=h.stock_id AND r.currency=h.currency
         JOIN portfolio_stocks s ON s.portfolio_id=h.portfolio_id AND s.id=h.stock_id
         LEFT JOIN portfolio_stock_sources o ON o.portfolio_id=h.portfolio_id AND o.stock_id=h.stock_id
         LEFT JOIN stock_master m ON m.id=s.stock_master_id
         LEFT JOIN stock_master p ON p.id=o.alias_master_id
         WHERE h.portfolio_id=? ORDER BY h.id,r.id", [id.into()]))
        .all(db).await.unwrap()
}

async fn existing(client: &Client, user: &Session) {
    save(
        client,
        user,
        "/api/allocation/sectors",
        json!({"upsert":[{"name":"광통신"},{"name":"기술"}]}),
        "personal",
    )
    .await;
    save(client,user,"/api/stocks",json!({"stocks":[
        {"name":"코히런트","symbol":"COHR","asset_class":"equity","sector":"광통신","target_weight":12,"note":"대표 메모"}
    ]}),"personal").await;
}

async fn first(client: &Client) {
    let user = login(client, "one", "one@example.com").await;
    existing(client, &user).await;
    let first = sync_file(client, &user, COHR).await;
    assert_eq!(first["unresolved_stocks"], json!(["코히어런트"]));
    let initial = stored(client, &user).await;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].stock_id, 2);
    assert!(initial[0].direct.is_none() && initial[0].linked.is_none());
    assert_eq!(initial[0].status, "observed");
    let result = get(client, &user, "/api/stocks/search?query=COHR").await;
    assert_eq!(result[0]["registered"], true);
    assert_eq!(result[0]["unresolved_ids"], json!([2]));
    save(client,&user,"/api/stocks",json!({"stocks":[{"id":2,"sector":"기술","sector_change_reason":"원본 배분","target_weight":7,"note":"원본 메모"}]}),"personal").await;
    let rows = get(client, &user, "/api/me/stocks").await;
    let link = json!({"parent_id":1,"expected_revision":by_id(&rows,2)["revision"],"expected_parent_symbol":"COHR",
        "expected_target_revision":by_id(&rows,1)["revision"],"copy_sectors":true,"reason":"원본 배분 선택"});
    save(client, &user, "/api/me/stocks/2/parent", link, "personal").await;
    let merged = dashboard(client, &user, "personal").await;
    assert_eq!(merged["stocks"].as_array().unwrap().len(), 1);
    assert_eq!(merged["stocks"][0]["sector"], "기술");
    assert_eq!(merged["stocks"][0]["note"], "대표 메모");
    assert_eq!(merged["stocks"][0]["targetWeight"], 12.);
    assert_eq!(merged["holdings"][0]["stockId"], 1);
    for file in [CODE, COHR] {
        let update = sync_file(client, &user, file).await;
        assert_eq!(update["accounts"][0]["updated"], 1);
        assert_eq!(update["accounts"][0]["created_stocks"], 0);
        assert_eq!(update["unresolved_stocks"], json!([]));
    }
    let linked = stored(client, &user).await;
    assert_eq!(linked.len(), 2);
    assert!(linked.iter().all(|p| p.holding_id == initial[0].holding_id
        && p.stock_id == 2
        && p.direct.is_none()
        && p.linked.as_deref() == Some("COHR")
        && p.status == "confirmed"));
    let rows = get(client, &user, "/api/me/stocks").await;
    save(
        client,
        &user,
        "/api/me/stocks/2/parent",
        json!({
            "expected_revision":by_id(&rows,2)["revision"],"expected_parent_id":1,"parent_id":null
        }),
        "personal",
    )
    .await;
    let after = sync_file(client, &user, COHR).await;
    assert_eq!(after["unresolved_stocks"], json!(["코히어런트"]));
    let original = dashboard(client, &user, "personal").await;
    assert_eq!(original["holdings"][0]["id"], merged["holdings"][0]["id"]);
    assert_eq!(original["holdings"][0]["stockId"], 2);
    assert_eq!(original["summary"]["totalValue"], 300000.);
    assert_eq!(by_id(&original["stocks"], 2)["note"], "원본 메모");
    let blocked = stored(client, &user).await;
    assert_eq!(blocked.len(), 2);
    assert!(
        blocked
            .iter()
            .all(|p| p.stock_id == 2 && p.linked.is_none() && p.status == "blocked")
    );
}

async fn second(client: &Client) {
    let user = login(client, "two", "two@example.com").await;
    let sys = login(client, "stock-admin", "stock-admin@example.com").await;
    let first = sync_file(client, &user, MRVL).await;
    assert_eq!(first["unresolved_stocks"], json!(["마벨 테크놀로지 그룹"]));
    let hit = get(client, &user, "/api/stocks/search?query=%EB%A7%88%EB%B2%A8").await;
    assert_eq!(hit[0]["name"], "마벨 테크놀로지");
    assert_eq!(hit[0]["registered"], false);
    assert_eq!(hit[0]["unresolved_ids"], json!([1]));
    let (code, quote) = post(
        client,
        &user,
        "/api/me/stocks/ticker-quote",
        json!({"symbol":"MRVL"}),
        "personal",
    )
    .await;
    assert_eq!(code, Status::Ok);
    assert_eq!(quote["price"], 100.);
    let rows = get(client, &user, "/api/me/stocks").await;
    let mut body = json!({"symbol":"MRVL","expected_symbol":null,"expected_revision":rows[0]["revision"],"share_broker":"KB증권"});
    assert_eq!(
        post(
            client,
            &user,
            "/api/me/stocks/1/ticker",
            body.clone(),
            "personal"
        )
        .await
        .0,
        Status::Forbidden
    );
    body["share_broker"] = Value::Null;
    save(
        client,
        &user,
        "/api/me/stocks/1/ticker",
        body.clone(),
        "personal",
    )
    .await;
    assert_eq!(
        post(client, &user, "/api/me/stocks/1/ticker", body, "personal")
            .await
            .0,
        Status::Conflict
    );
    let sync = sync_file(client, &user, MRVL).await;
    assert_eq!(sync["unresolved_stocks"], json!([]));
    let saved = get(client, &user, "/api/me/stocks").await;
    assert_eq!(saved[0]["id"], 1);
    assert_eq!(saved[0]["name"], "마벨 테크놀로지 그룹");
    assert_eq!(saved[0]["symbol"], "MRVL");
    assert_eq!(saved[0]["positions"], rows[0]["positions"]);
    let position = stored(client, &user).await;
    assert_eq!(position.len(), 1);
    assert_eq!(position[0].direct.as_deref(), Some("MRVL"));
    assert!(position[0].linked.is_none());
    assert_eq!(position[0].stock_id, 1);
    assert_eq!(position[0].status, "confirmed");
    assert!(
        !get(client, &sys, "/api/admin/stock-catalog")
            .await
            .to_string()
            .contains("마벨 테크놀로지 그룹")
    );
    sync_file(client, &sys, MRVL).await;
    let rows = get(client, &sys, "/api/me/stocks").await;
    let source = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "마벨 테크놀로지 그룹")
        .unwrap();
    let path = format!("/api/me/stocks/{}/ticker", source["id"]);
    save(
        client,
        &sys,
        &path,
        json!({"symbol":"MRVL","expected_revision":source["revision"],"share_broker":"KB증권"}),
        "personal",
    )
    .await;
    let next = login(client, "second-target", "second-target@example.com").await;
    let restored = sync_file(client, &next, MRVL).await;
    assert_eq!(restored["accounts"][0]["changes"][0]["reason"], "alias");
    assert_eq!(restored["unresolved_stocks"], json!([]));
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let txn = PortfolioDb::default_portfolio(db.clone())
        .begin()
        .await
        .unwrap();
    assert!(matches!(
        crate::stock_catalog::lookup(&txn, "다른 증권사", "마벨 테크놀로지 그룹", None)
            .await
            .unwrap(),
        crate::stock_catalog::Match::Missing
    ));
    txn.commit().await.unwrap();
}

#[tokio::test]
async fn s01_xlsx_existing_ticker_link_reimport_and_unlink() {
    let (client, _dir, _owner) = test_client(false).await;
    TEST_MARKET.scope(quote_stub, first(&client)).await;
}

#[tokio::test]
async fn s02_xlsx_search_quote_personal_correction_and_explicit_broker_share() {
    let (client, _dir, _owner) = test_client(false).await;
    TEST_MARKET.scope(quote_stub, second(&client)).await;
}

async fn third(client: &Client) {
    let user = login(client, "three", "three@example.com").await;
    existing(client, &user).await;
    sync_file(client, &user, CODE).await;
    save(
        client,
        &user,
        "/api/allocation/sectors",
        json!({"upsert":[{"id":1,"name":"광통신","benchmark_etfs":["XSCEN"]}]}),
        "personal",
    )
    .await;
    save(
        client,
        &user,
        "/api/stocks",
        json!({"stocks":[
            {"name":"타 섹터 종목","symbol":"SXTA","asset_class":"equity","sector":"기술"},
            {"name":"미분류 종목","symbol":"SXTB","asset_class":"equity"}
        ]}),
        "personal",
    )
    .await;
    let csv = "Fund Holdings as of,\"Dec 18, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nCOHR,코히어런트 주식,Equity,NYSE,20\nSXTA,다른 표기,Equity,NASDAQ,10\nSXTB,미분류 주식,Equity,NASDAQ,8\nSXTC,새 관심종목,Equity,NASDAQ,5\n";
    crate::research::cache_test_fund("XSCEN", csv.as_bytes()).await;
    let compare = async || {
        let (status,data)=post(client,&user,"/api/graphql",json!({"query":r#"{
            sectorEtf(sectorId:1,symbol:"XSCEN"){rows{name providerName symbol matchStatus held currentSectorWeight trackedStockId unresolvedIds}}
        }"#}),"personal").await;
        assert_eq!(status, Status::Ok);
        assert!(data.get("errors").is_none(), "{data}");
        data["data"]["sectorEtf"]["rows"].clone()
    };
    let before = get(client, &user, "/api/me/stocks").await;
    let positions = stored(client, &user).await;
    let sys = login(client, "stock-admin", "stock-admin@example.com").await;
    let global = get(client, &sys, "/api/admin/stock-catalog").await;
    let rows = compare().await;
    assert_eq!(rows[0]["name"], "코히런트");
    assert_eq!(rows[0]["providerName"], "코히어런트 주식");
    assert_eq!(rows[0]["matchStatus"], "matched");
    assert_eq!(rows[0]["currentSectorWeight"], 100.);
    assert_eq!(rows[0]["held"], true);
    assert_eq!(rows[1]["trackedStockId"], 2);
    assert_eq!(rows[2]["trackedStockId"], 3);
    assert!(rows[3]["trackedStockId"].is_null());
    assert_eq!(rows[3]["matchStatus"], "etf_only");
    assert_eq!(before, get(client, &user, "/api/me/stocks").await);
    assert_eq!(positions, stored(client, &user).await);
    assert_eq!(global, get(client, &sys, "/api/admin/stock-catalog").await);
    for (symbol, status) in [
        ("COHR", Status::Conflict),
        ("SXTA", Status::Conflict),
        ("SXTB", Status::Conflict),
        ("SXTC", Status::Ok),
        ("SXTC", Status::Conflict),
    ] {
        let (actual, msg) = post(
            client,
            &user,
            "/api/sectors/1/watchlist",
            json!({"symbol":symbol,"etf":"XSCEN"}),
            "personal",
        )
        .await;
        assert_eq!(actual, status, "{symbol} {msg}");
    }
    let saved = get(client, &user, "/api/me/stocks").await;
    assert_eq!(saved.as_array().unwrap().len(), 4);
    assert_eq!(
        by_id(&saved, 4)["sector_allocations"],
        json!([{"sector":"광통신","weight":100.0}])
    );
    assert_eq!(compare().await[3]["held"], false);
    assert_eq!(positions, stored(client, &user).await);
}

async fn fourth(client: &Client) {
    let user = login(client, "four", "four@example.com").await;
    existing(client, &user).await;
    for (i, file) in [CODE, COHR, CODE, COHR].into_iter().enumerate() {
        let result = sync_file(client, &user, file).await;
        let a = &result["accounts"][0];
        assert_eq!(a["created_stocks"], 0);
        assert_eq!(
            a["changes"][0]["reason"],
            if i % 2 == 0 { "file_code" } else { "account" }
        );
        assert_eq!(a["changes"][0]["stock_id"], 1);
        assert_eq!(a["updated"], usize::from(i > 0));
        let saved = dashboard(client, &user, "personal").await;
        assert_eq!(saved["holdings"][0]["id"], 1);
        assert_eq!(saved["summary"]["totalValue"], 300000.);
        assert_eq!(saved["stocks"].as_array().unwrap().len(), 1);
        assert_eq!(saved["stocks"][0]["name"], "코히런트");
        assert_eq!(saved["stocks"][0]["note"], "대표 메모");
        assert_eq!(saved["stocks"][0]["targetWeight"], 12.);
        assert_eq!(saved["stocks"][0]["sector"], "광통신");
    }
    let positions = stored(client, &user).await;
    assert_eq!(positions.len(), 2);
    assert!(positions.iter().all(|p| p.holding_id == 1
        && p.stock_id == 1
        && p.raw_name == "코히어런트"
        && p.direct.as_deref() == Some("COHR")
        && p.linked.is_none()
        && p.status == "confirmed"));
    assert_eq!(positions[0].raw_symbol, "COHR.K");
    assert!(positions[1].raw_symbol.is_empty());
}

async fn four_originals(client: &Client) {
    let user = login(client, "unresolved-four", "unresolved-four@example.com").await;
    let sectors = [
        "Robotics / Physical AI",
        "Nuclear",
        "AI Bio / Precision Medicine",
    ];
    save(
        client,
        &user,
        "/api/allocation/sectors",
        json!({"upsert":sectors.iter().map(|s|json!({"name":s})).collect::<Vec<_>>()}),
        "personal",
    )
    .await;
    let result = sync_file(client, &user, CASES).await;
    let names = [
        "KODEX 글로벌로봇(합성)",
        "RISE 글로벌원자력",
        "마벨 테크놀로지 그룹",
        "제너레이트 바이오메디슨스",
    ];
    assert_eq!(result["unresolved_stocks"], json!(names));
    let review = get(client, &user, "/api/me/stocks/recheck").await;
    assert_eq!(review["rows"].as_array().unwrap().len(), 4);
    let sources = get(client, &user, "/api/me/stocks").await;
    assert_eq!(sources.as_array().unwrap().len(), 6);
    for (index, name) in names.iter().enumerate() {
        let row = by_id(&sources, index as i64 + 1);
        assert_eq!(row["name"], *name);
        assert!(row["symbol"].is_null());
        assert_eq!(row["positions"].as_array().unwrap().len(), 1);
        if index == 2 {
            assert_eq!(row["sector_allocations"], json!([]));
        } else {
            let sector = sectors[if index == 3 { 2 } else { index }];
            assert_eq!(
                row["sector_allocations"],
                json!([{"sector":sector,"weight":100.0}])
            );
        }
    }
    assert_eq!(by_id(&sources, 5)["asset_class"], "cash");
    assert!(
        by_id(&sources, 6)["positions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        dashboard(client, &user, "personal").await["summary"]["totalValue"],
        400000.
    );
    let result = sync_file(client, &user, CASES).await;
    assert_eq!(result["accounts"][0]["created_stocks"], 0);
    assert_eq!(result["accounts"][0]["updated"], 6);
}

async fn digits(client: &Client) {
    let user = login(client, "digits", "digits@example.com").await;
    let result = sync_file(client, &user, DIGITS).await;
    let source = get(client, &user, "/api/me/stocks").await;
    assert_eq!(source.as_array().unwrap().len(), 2);
    assert_eq!(by_id(&source, 1)["symbol_key"], "005930");
    assert_eq!(by_id(&source, 2)["symbol_key"], "5930.T");
    assert_eq!(by_id(&source, 1)["positions"].as_array().unwrap().len(), 4);
    assert_eq!(result["accounts"][0]["changes"][0]["duplicate"], true);
    assert_eq!(result["accounts"][0]["changes"][4]["duplicate"], false);
    let groups = result["accounts"][0]["duplicate_groups"]
        .as_array()
        .unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["quantity"], 4.);
    assert_eq!(groups[0]["market_value"], 460.);
}

#[tokio::test]
async fn s03_etf_alternate_korean_name_is_read_only_until_new_watch_is_selected() {
    let (client, _dir, _owner) = test_client(false).await;
    TEST_MARKET.scope(quote_stub, third(&client)).await;
}

#[tokio::test]
async fn s04_xlsx_switching_between_code_and_korean_name_preserves_one_position() {
    let (client, _dir, _owner) = test_client(false).await;
    fourth(&client).await;
}

#[tokio::test]
async fn s12_xlsx_number_prefix_suffix_and_foreign_exchange() {
    let (client, _dir, _owner) = test_client(false).await;
    digits(&client).await;
}

#[tokio::test]
async fn s14_xlsx_four_unresolved_originals_exclude_cash_and_zero_quantity() {
    let (client, _dir, _owner) = test_client(false).await;
    four_originals(&client).await;
}

#[tokio::test]
#[ignore = "별도의 빈 MySQL 테스트 DB 필요"]
async fn mysql_stock_schema_scenarios() {
    let target =
        crate::db::DatabaseTarget::try_from(std::env::var("STOCK_TEST_MYSQL_URL").unwrap())
            .unwrap();
    assert!(matches!(target, crate::db::DatabaseTarget::Mysql(_)));
    let dir = tempfile::tempdir().unwrap();
    let (client, _owner) = super::super::tests::client_for(target, dir.path(), false).await;
    TEST_MARKET
        .scope(quote_stub, async {
            first(&client).await;
            four_originals(&client).await;
            second(&client).await;
            third(&client).await;
            fourth(&client).await;
            digits(&client).await;
        })
        .await;
}

/// 브라우저의 HTTP 요청을 표준 입출력으로 Rocket 로컬 클라이언트에 전달한다.
/// 별도 포트·실제 세션·운영 서버나 외부 시세 조회가 필요 없다.
#[tokio::test]
#[ignore = "웹 빌드 및 Playwright Chromium 테스트 환경 필요"]
async fn chromium_stock_workflows() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::process::Stdio;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        process::Command,
    };
    let (client, _dir, owner) = test_client(false).await;
    let user = login(&client, "ui-member", "ui-member@example.com").await;
    join(&client, &owner, &user).await;
    let sys = login(&client, "stock-admin", "stock-admin@example.com").await;
    existing(&client, &user).await;
    existing(&client, &sys).await;
    save(
        &client,
        &user,
        "/api/allocation/sectors",
        json!({"upsert":[{"id":1,"name":"광통신","benchmark_etfs":["XSCEN"]}]}),
        "personal",
    )
    .await;
    crate::research::cache_test_fund("XSCEN","Fund Holdings as of,\"Dec 18, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nCOHR,코히어런트 주식,Equity,NYSE,20\nSXTC,새 관심종목,Equity,NASDAQ,5\n".as_bytes()).await;
    let mut node = Command::new("node")
        .arg("../web/tests/stock-ui.cjs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut requests = BufReader::new(node.stdout.take().unwrap()).lines();
    let mut replies = node.stdin.take().unwrap();
    let listen = async {
        while let Some(line) = requests.next_line().await.unwrap() {
            let req: Value = serde_json::from_str(&line).unwrap();
            let path = req["path"].as_str().unwrap().to_string();
            assert!(path.starts_with("/api/"));
            let who = if req["admin"] == true { &sys } else { &user };
            let mut request = match req["method"].as_str().unwrap() {
                "POST" => client.post(path),
                "DELETE" => client.delete(path),
                "GET" => client.get(path),
                other => panic!("지원하지 않는 테스트 메서드 {other}"),
            }
            .cookie(who.clone());
            for header in ["content-type", "x-portfolio-view"] {
                if let Some(text) = req["headers"][header].as_str() {
                    request = request.header(Header::new(header, text.to_string()));
                }
            }
            let body = STANDARD.decode(req["body"].as_str().unwrap()).unwrap();
            let res = TEST_MARKET
                .scope(quote_stub, request.body(body).dispatch())
                .await;
            let status = res.status().code;
            let kind = res
                .content_type()
                .map_or("text/plain".to_string(), |c| c.to_string());
            let body = res.into_string().await.unwrap_or_default();
            let response = json!({"id":req["id"],"status":status,"contentType":kind,"body":body});
            replies
                .write_all(format!("{response}\n").as_bytes())
                .await
                .unwrap();
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(120), listen)
        .await
        .unwrap();
    assert!(
        node.wait().await.unwrap().success(),
        "Chromium 화면 검증 실패"
    );
    let final_state = dashboard(&client, &user, "personal").await;
    assert_eq!(final_state["summary"]["totalValue"], 450000.);
    assert_eq!(final_state["summary"]["holdingCount"], 2);
}
