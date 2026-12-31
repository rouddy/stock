//! 임시 원장과 서로 다른 로그인 세션으로 실제 HTTP 진입점을 검증한다.
use super::{
    stock_admin::save_admin_ticker,
    tests::{login, test_client, web_query},
    *,
};
use rocket::http::{Cookie, Header};
use rocket::local::asynchronous::Client;
use sea_orm::ConnectionTrait;
use crate::portfolio_db::PortfolioDb;
use serde_json::{Value, json};

#[path = "stock_catalog_tests.rs"]
mod stock_catalog_tests;
#[path = "personal_stock_tests.rs"]
mod personal_stock_tests;
#[path = "schema_scenario_tests.rs"]
mod schema_scenario_tests;

type Session = Cookie<'static>;

async fn post(client: &Client, who: &Session, url: &str, body: Value, view: &str) -> (Status, Value) {
    let response = client
        .post(url)
        .cookie(who.clone())
        .header(ContentType::JSON)
        .header(Header::new("X-Portfolio-View", view.to_owned()))
        .body(body.to_string())
        .dispatch()
        .await;
    let status = response.status();
    let text = response.into_string().await.unwrap_or_default();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn save(client: &Client, who: &Session, url: &str, body: Value, view: &str) {
    let (status, value) = post(client, who, url, body, view).await;
    assert_eq!(status, Status::Ok, "{value}");
}

async fn dashboard(client: &Client, who: &Session, view: &str) -> Value {
    let (status, value) = post(client,who,"/api/graphql",json!({"query":
        "{ summary { totalValue holdingCount } accounts { id accountNumber portfolioOwner value } holdings { id stockId owner accountId fxRate } stocks { id name symbol targetWeight sector assetClass valueKrw note strategyTags } strategy { assetClasses { code } sectors { name } } }"}),view).await;
    assert_eq!(status, Status::Ok, "{value}");
    assert!(value.get("errors").is_none(), "{value}");
    value["data"].clone()
}

#[tokio::test]
async fn sector_page_queries_match_server_schema_without_external_requests() {
    let (client, _dir, session) = test_client(false).await;
    save(&client, &session, "/api/allocation/sectors", json!({"upsert":[
        {"name":"기술","benchmark_etfs":["XTAB"]}
    ]}), "combined").await;
    crate::research::cache_test_fund("XTAB", b"Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nAA,Stock,Equity,NASDAQ,20\n").await;
    for (name, variables) in [
        ("MarketCaps", json!({"sectorId":1})),
        ("CompareEtf", json!({"sectorId":1,"symbol":"XTAB"})),
        ("EtfListings", json!({"symbols":[]})),
        ("FindEtfs", json!({"query":" "})),
    ] {
        let request = json!({"query":web_query(name),"variables":variables});
        let (status, body) = post(&client, &session, "/api/graphql", request, "combined").await;
        assert_eq!(status, Status::Ok);
        // 검색어 오류는 외부 접속 전에 발생한다. 스키마 검증까지 통과해야 이 메시지를 받는다.
        if name == "FindEtfs" {
            assert_eq!(body["errors"][0]["message"], "ETF 검색어를 1~100자로 입력하세요");
        } else {
            assert!(body.get("errors").is_none(), "{name} 스키마 불일치: {body}");
        }
    }
}

#[tokio::test]
async fn sector_detail_uses_unrounded_amounts_for_both_weight_bases() {
    let (client, _dir, session) = test_client(false).await;
    save(&client, &session, "/api/allocation/sectors", json!({"upsert":[
        {"name":"기술","target_weight":62.5,"benchmark_etfs":["XMIX"]}
    ]}), "combined").await;
    save(&client, &session, "/api/stocks", json!({"stocks":[
        {"name":"일부 배정","symbol":"AAA","asset_class":"equity","sector_allocations":[{"sector":"기술","weight":25}]},
        {"name":"ETF 밖 종목","symbol":"BBB","asset_class":"equity","sector":"기술"}
    ]}), "combined").await;
    save(&client, &session, "/api/holdings", json!({"holdings":[
        {"stock_id":1,"market_value":101}, {"stock_id":2,"market_value":101}
    ]}), "combined").await;
    let request = json!({"query":web_query("Dashboard"),"variables":{"changeLimit":20,"includeHoldings":false}});
    let (_, body) = post(&client, &session, "/api/graphql", request, "combined").await;
    assert!(body.get("errors").is_none(), "{body}");
    let sector = &body["data"]["summary"]["sectors"][0];
    assert_eq!(sector["currentValue"], 126.0);
    assert_eq!(sector["weightInEquity"], 62.5);
    assert_eq!(sector["status"], "OK");
    assert_eq!(sector["fullHoldings"], json!({
        "currentValue":202.0, "weightInEquity":100.0, "weightInTotal":100.0, "diffPp":37.5, "status":"OVER"
    }));
    assert_eq!(sector["positions"][1], json!({
        "stockId":1, "valueKrw":25.0, "weight":20.0, "fullWeight":50.0
    }));
    crate::research::cache_test_fund("XMIX", b"Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nAAA,Stock,Equity,NASDAQ,15\n").await;
    let request = json!({"query":web_query("CompareEtf"),"variables":{"sectorId":1,"symbol":"XMIX"}});
    let (_, body) = post(&client, &session, "/api/graphql", request, "combined").await;
    assert!(body.get("errors").is_none(), "{body}");
    let row = &body["data"]["sectorEtf"]["rows"][0];
    assert_eq!(row["holding"], json!({
        "fullValueKrw":101.0, "allocatedValueKrw":25.0, "allocationPct":25.0, "fullWeight":50.0
    }));
    // ETF에 포함되지 않은 종목도 분모에 넣고, 25.25원을 그대로 사용해야 20%다.
    assert_eq!(row["currentSectorWeight"], 20.0);
    assert_eq!(row["currentDiffPp"], 5.0);
    assert_eq!(row["fullDiffPp"], 35.0);
}

#[tokio::test]
async fn sector_etf_top_ten_can_only_create_new_watch_stocks() {
    let (client, _dir, session) = test_client(false).await;
    let mut csv = String::from("Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\n");
    for n in 1..=12 {
        let exchange = if n == 10 { "Unknown" } else { "NASDAQ" };
        csv.push_str(&format!("C{n},기업{n},Equity,{exchange},{n}\n"));
    }
    crate::research::cache_test_fund("XTEST", csv.as_bytes()).await;
    save(&client, &session, "/api/allocation/sectors", json!({"upsert":[
        {"name":"기술","benchmark_etfs":["xtest"]}, {"name":"기타"}
    ]}), "combined").await;
    save(&client, &session, "/api/stocks", json!({"stocks":[
        {"name":"기존","symbol":"C11.NAS","asset_class":"equity","sector":"기타","target_weight":5},
        {"name":"기업9","asset_class":"equity","sector":"기술","target_weight":7}
    ]}), "combined").await;
    save(&client, &session, "/api/holdings", json!({"holdings":[
        {"stock_id":2,"market_value":100}
    ]}), "combined").await;
    let query = json!({"query":r#"{ strategy { sectors { benchmarkEtfs } } stocks { id symbol }
        sectorEtf(sectorId:1, symbol:"XTEST") {
            asOf rows { symbol etfWeight currentSectorWeight held matchStatus trackedStockId }
        } }"#});
    let (_, result) = post(&client, &session, "/api/graphql", query.clone(), "combined").await;
    assert_eq!(result["data"]["strategy"]["sectors"][0]["benchmarkEtfs"], json!(["XTEST"]));
    let rows = result["data"]["sectorEtf"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[0]["symbol"], "C12");
    assert_eq!(rows[0]["etfWeight"], 12.0);
    assert_eq!(rows[0]["matchStatus"], "etf_only");
    assert_eq!(rows[0]["currentSectorWeight"], 0.0);
    assert_eq!(rows[1]["trackedStockId"], 1);
    assert_eq!(rows[2]["matchStatus"], "unresolved");
    assert_eq!(rows[3]["symbol"], "C9");
    assert_eq!(rows[3]["matchStatus"], "etf_only");
    assert!(rows[3]["currentSectorWeight"].is_null());

    let url = "/api/sectors/1/watchlist";
    assert_eq!(post(&client,&session,url,json!({"etf":"XTEST","symbol":"C9"}),"combined").await.0,Status::Conflict);
    for (symbol, status) in [("C1",Status::BadRequest), ("C10",Status::BadRequest),
        ("C11",Status::Conflict), ("C12",Status::Ok), ("C12",Status::Conflict),
        ("C9",Status::Ok), ("C9",Status::Conflict)] {
        let reviewed = if symbol == "C9" { vec![2] } else { vec![] };
        let req = json!({"etf":"XTEST","symbol":symbol,"reviewed":reviewed});
        assert_eq!(post(&client,&session,url,req,"combined").await.0, status);
    }
    let (_, updated) = post(&client, &session, "/api/graphql", query, "combined").await;
    let rows = &updated["data"]["sectorEtf"]["rows"];
    assert_eq!(rows[0]["held"], false);
    assert_eq!(rows[3]["matchStatus"], "matched");
    assert_eq!(rows[3]["held"], false);
    assert!(rows[3]["currentSectorWeight"].is_null());
    let symbols = updated["data"]["stocks"].as_array().unwrap();
    assert!(symbols.contains(&json!({"id":2,"symbol":null})));
    assert!(symbols.contains(&json!({"id":4,"symbol":"C9"})));
    let view = dashboard(&client, &session, "combined").await;
    assert_eq!(view["summary"]["holdingCount"], 1);
    assert_eq!(view["holdings"][0]["stockId"], 2);
    let mut stocks: Vec<_> = view["stocks"].as_array().unwrap().iter().collect();
    stocks.sort_by_key(|stock| stock["id"].as_i64());
    assert_eq!(stocks.len(), 4);
    assert_eq!(stocks[0]["name"], "기존");
    assert_eq!(stocks[0]["targetWeight"], 5.0);
    assert_eq!(stocks[0]["sector"], "기타");
    assert_eq!(stocks[1]["name"], "기업9");
    assert_eq!(stocks[1]["targetWeight"], 7.0);
    assert_eq!(stocks[2]["name"], "기업12");
    assert_eq!(stocks[2]["sector"], "기술");
    assert!(stocks[2]["targetWeight"].is_null());
    assert_eq!(stocks[3]["name"], "기업9");
    assert_eq!(stocks[3]["sector"], "기술");
    assert!(stocks[3]["targetWeight"].is_null());
}

#[tokio::test]
async fn accepted_family_shares_balances_and_keeps_strategies_independent() {
    let (client, _dir, parent) = test_client(false).await;
    check_family(client, parent).await;
}

#[tokio::test]
#[ignore = "requires STOCK_TEST_MYSQL_URL pointing at a fresh, disposable MySQL database"]
async fn mysql_family_and_tokens() {
    let target = crate::db::DatabaseTarget::try_from(std::env::var("STOCK_TEST_MYSQL_URL").unwrap()).unwrap();
    assert!(matches!(target, crate::db::DatabaseTarget::Mysql(_)));
    let dir = tempfile::tempdir().unwrap();
    let (client, owner) = super::tests::client_for(target.clone(), dir.path(), false).await;
    super::tests::check_integration_settings(&client, &owner).await;
    // MySQL DDL 적용 직후 버전 기록 전에 중단된 상황을 재현한다.
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    assert!(db.execute_unprepared("DELETE FROM schema_migrations WHERE version>=13").await.unwrap().rows_affected() >= 2);
    check_family(client, owner).await;
    // Reconnect to verify migration replay and persistent member routing.
    let (client, owner) = super::tests::client_for(target, dir.path(), false).await;
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let migrated = db.query_all_raw(auth::sql(db,
        "SELECT portfolio_id,stock_id,status FROM portfolio_stock_mappings WHERE source='legacy' AND raw_name='공통 종목'",
        [],
    )).await.unwrap();
    assert_eq!(migrated.len(), 2);
    assert!(migrated.iter().all(|row| row.try_get::<String>("", "status").unwrap() == "observed"));
    super::tests::check_token_lifecycle(&client, owner.clone()).await;
    check_management(&client).await;
    check_templates(&client).await;
    check_zero_balance_classification(&client).await;
    stock_catalog_tests::check_catalog(&client, &owner).await;
    stock_catalog_tests::check_alias_control(&client, &owner).await;
    stock_catalog_tests::check_listings(&client, &owner).await;
    check_stock_parents(&client).await;
    let copy_user = login(&client, "choice", "choice@example.com").await;
    personal_stock_tests::check_link_choices(&client, &copy_user).await;
    personal_stock_tests::check_recheck(&client).await;
    personal_stock_tests::check_family_names(&client).await;
    super::mcp_oauth_tests::check_oauth(&client, owner).await;
}

async fn check_family(client: Client, parent: Session) {
    let child = login(&client, "child", "child@example.com").await;
    let stranger = login(&client, "other", "other@example.com").await;
    let classes = &dashboard(&client, &child, "combined").await["strategy"]["assetClasses"];
    assert_eq!(classes, &json!([{"code":"equity"},{"code":"cash"},{"code":"bond"}]));

    for (session, rate, target) in [(&parent, 1200, 60), (&child, 1500, 30)] {
        save(
            &client,
            session,
            "/api/accounts",
            json!({"accounts":[{"company":"증권사","account_number":"123","account_type":"isa"}]}),
            "combined",
        )
        .await;
        save(
            &client,
            session,
            "/api/market-data",
            json!({"fx_rates":{"USD":rate}}),
            "combined",
        )
        .await;
        save(
            &client,
            session,
            "/api/stocks",
            json!({"stocks":[{"symbol":"AAA","name":"공통 종목","asset_class":"equity","target_weight":target}]}),
            "combined",
        )
        .await;
        save(
            &client,
            session,
            "/api/holdings",
            json!({"holdings":[{"stock_id":1,"account_id":1,"currency":"USD","market_value":10}]}),
            "combined",
        )
        .await;
    }
    save(
        &client,
        &child,
        "/api/allocation/asset-classes",
        json!({"upsert":[{"code":"metal","name":"금속","target_weight":10}],"delete":[]}),
        "combined",
    )
    .await;
    save(&client,&child,"/api/holdings",json!({"holdings":[{"name":"자녀 종목","symbol":"BBB","asset_class":"metal","currency":"KRW","market_value":125}]}),"combined").await;
    for (session, name) in [(&parent, "통합 기술"), (&child, "개인 기술")] {
        save(
            &client,
            session,
            "/api/allocation/sectors",
            json!({"upsert":[{"name":name,"target_weight":100}],"delete_ids":[]}),
            "combined",
        )
        .await;
    }
    save(
        &client,
        &child,
        "/api/allocation/stocks",
        json!({"stocks":[{"id":1,"asset_class":"equity","sector":"개인 기술","sector_change_reason":"초기 분류"}]}),
        "combined",
    )
    .await;
    assert_eq!(
        post(
            &client,
            &parent,
            "/api/family/invitations",
            json!({"email":"CHILD@example.com"}),
            "combined"
        )
        .await
        .0,
        Status::Created
    );
    let session: Value = client
        .get("/api/auth/session")
        .cookie(child.clone())
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    let id = session["invitations"][0]["id"].as_i64().unwrap();
    let url = format!("/api/family/invitations/{id}/accept");
    assert_eq!(
        post(&client, &stranger, &url, json!({}), "combined").await.0,
        Status::Conflict
    );
    assert_eq!(
        dashboard(&client, &parent, "combined").await["summary"]["totalValue"],
        12000.0
    );
    assert_eq!(
        post(&client, &child, &url, json!({}), "combined").await.0,
        Status::NoContent
    );
    assert_eq!(
        post(&client, &child, &url, json!({}), "personal").await.0,
        Status::Conflict
    );

    let family = dashboard(&client, &parent, "combined").await;
    let child_family = dashboard(&client, &child, "combined").await;
    assert_eq!(family["summary"], child_family["summary"]);
    assert_eq!(child_family["stocks"][0]["targetWeight"], 30.0);
    assert_eq!(child_family["stocks"][0]["sector"], "개인 기술");
    assert_eq!(child_family["strategy"]["sectors"][0]["name"], "개인 기술");
    assert_eq!(family["stocks"][0]["sector"], Value::Null);
    assert_eq!(family["strategy"]["sectors"][0]["name"], "통합 기술");
    assert_eq!(dashboard(&client, &parent, "personal").await["summary"]["totalValue"], 12000.0);
    // 두 사용자의 개인 ID가 같아도 다른 사용자의 잔고는 음수이므로 수정할 수 없다.
    let foreign_id = child_family["holdings"].as_array().unwrap().iter()
        .find_map(|h| h["id"].as_i64().filter(|id| *id < 0)).unwrap();
    assert_eq!(post(&client, &child, "/api/holdings",
        json!({"holdings":[{"id":foreign_id,"market_value":900}]}), "combined").await.0, Status::BadRequest);
    assert_eq!(post(&client, &child, "/api/graphql", json!({"query":"{stocks{id}}"}), "unknown").await.0, Status::BadRequest);
    assert_eq!(family["summary"]["totalValue"], 27125.0);
    assert_eq!(family["accounts"].as_array().unwrap().len(), 2);
    assert_ne!(family["accounts"][0]["id"], family["accounts"][1]["id"]);
    assert_eq!(family["accounts"][0]["portfolioOwner"], "child@example.com");
    assert_eq!(family["accounts"][1]["portfolioOwner"], "owner@example.com");
    assert_eq!(family["stocks"][0]["valueKrw"], 27000.0);
    assert_eq!(family["stocks"][0]["targetWeight"], 60.0);
    assert_eq!(family["stocks"][1]["assetClass"], ":unassigned");
    let id = family["stocks"][1]["id"].as_i64().unwrap();
    assert!(id < 0);

    let allocation = json!({"stocks":[{"id":id,"asset_class":"equity","sector":"통합 기술","target_weight":18,"sector_change_reason":"가족 전략 편입"}]});
    assert_eq!(
        post(
            &client,
            &child,
            "/api/allocation/stocks",
            allocation.clone(),
            "combined"
        )
        .await
        .0,
        Status::BadRequest
    );
    assert_eq!(
        post(
            &client,
            &stranger,
            "/api/allocation/stocks",
            allocation.clone(),
            "combined"
        )
        .await
        .0,
        Status::BadRequest
    );
    save(&client, &parent, "/api/allocation/stocks", allocation, "combined").await;
    let combined = dashboard(&client, &parent, "combined").await;
    assert_eq!(dashboard(&client, &parent, "personal").await["stocks"].as_array().unwrap().len(), 1);
    assert_eq!(combined["stocks"][1]["targetWeight"], 18.0);
    assert_eq!(combined["stocks"][1]["sector"], "통합 기술");
    let private = dashboard(&client, &child, "personal").await;
    assert_eq!(private["summary"]["totalValue"], 15125.0);
    assert_eq!(private["stocks"][0]["targetWeight"], 30.0);
    assert_eq!(private["stocks"][0]["sector"], "개인 기술");
    assert_eq!(private["stocks"][1]["assetClass"], "metal");
    assert!(private["stocks"][1]["targetWeight"].is_null());
    assert_eq!(
        dashboard(&client, &stranger, "combined").await["summary"]["holdingCount"],
        0
    );
    assert_eq!(child_family, dashboard(&client, &child, "combined").await);
    // 구성원도 가족 화면에서 자신의 목표를 수정한다.
    save(&client, &child, "/api/allocation/stocks",
        json!({"stocks":[{"id":1,"asset_class":"equity","target_weight":41}]}), "combined").await;
    assert_eq!(dashboard(&client, &child, "personal").await["stocks"][0]["targetWeight"], 41.0);
    assert_eq!(dashboard(&client, &parent, "combined").await, combined);
    let private = dashboard(&client, &child, "personal").await;
    let again = login(&client, "child", "child@example.com").await;
    assert_eq!(private, dashboard(&client, &again, "personal").await);
}

async fn session_info(client: &Client, who: &Session) -> Value {
    client.get("/api/auth/session").cookie(who.clone()).dispatch().await.into_json().await.unwrap()
}

async fn join(client: &Client, admin: &Session, member: &Session) {
    let email = session_info(client, member).await["user"]["email"].clone();
    let (status, body) = post(client, admin, "/api/family/invitations", json!({"email":email}), "personal").await;
    assert_eq!(status, Status::Created, "{body}");
    let id = session_info(client, member).await["invitations"][0]["id"].as_i64().unwrap();
    let url = format!("/api/family/invitations/{id}/accept");
    assert_eq!(post(client, member, &url, json!({}), "personal").await.0, Status::NoContent);
}

#[tokio::test]
async fn ticker_management_uses_the_admin_ledger_and_preserves_other_stock_fields() {
    let (client, _dir, admin) = test_client(false).await;
    let member = login(&client, "ticker-member", "ticker-member@example.com").await;
    join(&client, &admin, &member).await;
    save(&client, &admin, "/api/stocks", json!({"stocks":[
        {"name":"코히어런트","asset_class":"equity","target_weight":4.0,"note":"광통신"},
        {"name":"삼성전자","asset_class":"equity","symbol":"005930.KS"}
    ]}), "personal").await;
    save(&client, &member, "/api/stocks", json!({"stocks":[
        {"name":"가족 보유 종목","asset_class":"equity","symbol":"MRVL"}
    ]}), "personal").await;

    let url = "/api/admin/stocks";
    assert_eq!(client.get(url).dispatch().await.status(), Status::Unauthorized);
    assert_eq!(client.get(url).cookie(member.clone()).dispatch().await.status(), Status::Forbidden);
    let rows = client.get(url).cookie(admin.clone()).header(Header::new("X-Portfolio-View", "combined"))
        .dispatch().await.into_json::<Value>().await.unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row["id"] == 1 && row["name"] == "코히어런트" && row["symbol"].is_null()));

    for url in ["/api/admin/stocks/ticker-quote", "/api/admin/stocks/1/ticker"] {
        let invalid = json!({"symbol":"COHR,MRVL","expected_symbol":null});
        assert_eq!(post(&client, &member, url, invalid.clone(), "personal").await.0, Status::Forbidden);
        assert_eq!(post(&client, &admin, url, invalid, "personal").await.0, Status::BadRequest);
    }

    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let cfg: &AppConfig = client.rocket().state().unwrap();
    let user = auth::User::from_row(db.query_one_raw(auth::sql(db,
        "SELECT u.*, p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id WHERE email=?",
        ["owner@example.com".into()],
    )).await.unwrap().unwrap()).unwrap();
    let quote = |symbol: &str| crate::research::market_caps::TickerQuote {
        symbol: symbol.into(), name: "코히런트".into(), price: 1.0, exchange: None, currency: None,
    };
    assert_eq!(save_admin_ticker(db, cfg, &user, 1, &None, &quote("005930")).await.unwrap_err().0, Status::Conflict);
    save_admin_ticker(db, cfg, &user, 1, &None, &quote("COHR")).await.unwrap();
    assert_eq!(save_admin_ticker(db, cfg, &user, 1, &None, &quote("MRVL")).await.unwrap_err().0, Status::Conflict);
    let own = PortfolioDb::new(db.clone(), user.portfolio_id);
    let saved = crate::model::load_stock(&own, 1).await.unwrap().unwrap();
    assert_eq!(saved.symbol.as_deref(), Some("COHR"));
    let txn = own.begin().await.unwrap();
    assert!(matches!(crate::stock_catalog::lookup(&txn, "", "코히어런트", None).await.unwrap(),
        crate::stock_catalog::Match::Missing));
    txn.commit().await.unwrap();
    assert_eq!(saved.target_weight, Some(4.0));
    assert_eq!(saved.note.as_deref(), Some("광통신"));

    let transfer = format!("/api/family/transfer/{}", session_info(&client, &member).await["user"]["id"]);
    assert_eq!(post(&client, &admin, &transfer, json!({}), "personal").await.0, Status::NoContent);
    assert_eq!(save_admin_ticker(db, cfg, &user, 1, &Some("COHR".into()), &quote("MRVL")).await.unwrap_err().0, Status::Forbidden);
}

#[tokio::test]
async fn stock_parents_combine_broker_names_without_changing_account_balances() {
    let (client, _dir, _) = test_client(false).await;
    check_stock_parents(&client).await;
}

async fn check_stock_parents(client: &Client) {
    let admin = login(client, "stock-admin", "stock-admin@example.com").await;
    let member = login(client, "stock-member", "stock-member@example.com").await;
    join(client, &admin, &member).await;
    save(client, &admin, "/api/accounts", json!({"accounts":[
        {"company":"KB증권","account_number":"111","account_type":"general"},
        {"company":"삼성증권","account_number":"222","account_type":"general"}
    ]}), "personal").await;
    save(client, &admin, "/api/allocation/sectors", json!({"upsert":[
        {"name":"AI 광통신","benchmark_etfs":["XOPT"]}, {"name":"원래 분류"}
    ]}), "personal").await;
    save(client, &admin, "/api/stocks", json!({"stocks":[
        {"name":"코히어런트","asset_class":"equity","sector":"원래 분류","target_weight":8},
        {"name":"Coherent","symbol":"COHR","asset_class":"equity","sector":"AI 광통신","target_weight":12},
        {"name":"코히런트 주식","asset_class":"equity"},
        {"name":"마벨","symbol":"MRVL","asset_class":"equity"}
    ]}), "personal").await;
    save(client, &admin, "/api/holdings", json!({"holdings":[
        {"stock_id":1,"account_id":1,"quantity":2,"market_value":200},
        {"stock_id":3,"account_id":2,"quantity":3,"market_value":300}
    ]}), "personal").await;
    let link = json!({"parent_id":2,"expected_parent_id":null,"expected_parent_symbol":"COHR"});
    let name = json!({"display_name":" 코히런트 ","expected_display_name":null,"expected_symbol":"COHR"});
    let source_url = "/api/admin/stocks/1/parent";
    let name_url = "/api/admin/stocks/2/display-name";
    for (url, body) in [(source_url, link.clone()), (name_url, name.clone())] {
        assert_eq!(post(client, &member, url, body, "combined").await.0, Status::Forbidden);
    }
    for target in [1, 3, 999] {
        assert_eq!(post(client, &admin, source_url, json!({"parent_id":target}), "personal").await.0, Status::BadRequest);
    }
    assert_eq!(post(client, &admin, "/api/admin/stocks/2/parent", link.clone(), "personal").await.0, Status::BadRequest);
    assert_eq!(post(client, &admin, "/api/admin/stocks/1/display-name", name.clone(), "personal").await.0, Status::BadRequest);
    assert_eq!(post(client, &admin, source_url, json!({"parent_id":2,"expected_parent_symbol":"OLD"}), "personal").await.0, Status::Conflict);
    save(client, &admin, source_url, link.clone(), "personal").await;
    let mut share = link.clone();
    share["share_broker"] = json!("삼성증권");
    save(client, &admin, "/api/admin/stocks/3/parent", share, "combined").await;
    save(client, &admin, name_url, name.clone(), "personal").await;
    // 목록 조회 후에 다른 세션이 수정한 값을 덮어쓰거나 일반 종목 API로 관계를 깨지 않는다.
    assert_eq!(post(client, &admin, source_url, link, "personal").await.0, Status::Conflict);
    assert_eq!(post(client, &admin, name_url, name, "personal").await.0, Status::Conflict);
    for item in [json!({"id":1,"symbol":"NEW"}), json!({"id":2,"symbol":null})] {
        assert_eq!(post(client, &admin, "/api/stocks", json!({"stocks":[item]}), "personal").await.0, Status::BadRequest);
    }
    let rows = client.get("/api/admin/stocks").cookie(admin.clone()).dispatch().await.into_json::<Value>().await.unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().any(|r| r["id"] == 1 && r["name"] == "코히어런트" && r["parent_id"] == 2 && r["symbol"].is_null()));
    assert!(rows.iter().any(|r| r["id"] == 2 && r["name"] == "Coherent" && r["display_name"] == "코히런트"));
    let view = dashboard(client, &admin, "personal").await;
    let holdings = view["holdings"].as_array().unwrap();
    assert_eq!(holdings.len(), 2);
    assert!(holdings.iter().all(|h| h["stockId"] == 2));
    assert_ne!(holdings[0]["accountId"], holdings[1]["accountId"]);
    assert_ne!(holdings[0]["id"], holdings[1]["id"]);
    assert_eq!(view["stocks"].as_array().unwrap().len(), 2);
    let parent = view["stocks"].as_array().unwrap().iter().find(|s| s["id"] == 2).unwrap();
    assert_eq!(parent["name"], "코히런트");
    assert_eq!(parent["sector"], "AI 광통신");
    assert_eq!(parent["targetWeight"], 12.0);
    assert_eq!(parent["valueKrw"], 500.0);
    crate::research::cache_test_fund("XOPT", b"Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nCOHR,Coherent,Equity,NYSE,20\n").await;
    let (_, etf) = post(client, &admin, "/api/graphql", json!({"query":r#"{
        sectorEtf(sectorId:1,symbol:"XOPT") { rows { held matchStatus name symbol currentSectorWeight } }
    }"#}), "personal").await;
    assert_eq!(etf["data"]["sectorEtf"]["rows"][0], json!({
        "held":true,"matchStatus":"matched","name":"코히런트","symbol":"COHR","currentSectorWeight":100.0
    }), "{etf}");
    save(client, &admin, "/api/market-data", json!({"prices":[{"symbol":"COHR.K","price":150}]}), "personal").await;
    save(client, &admin, "/api/holdings", json!({"holdings":[{"id":1,"stock_id":2,"quantity":2}]}), "personal").await;
    assert_eq!(dashboard(client, &admin, "personal").await["summary"]["totalValue"], 750.0);
    // 다른 원장에서도 연결된 원본 두 건은 한 종목이다. 내 전략과 메모는 공유하지 않는다.
    let family = dashboard(client, &member, "combined").await;
    assert_eq!(family["stocks"].as_array().unwrap().len(), 1);
    assert_eq!(family["stocks"][0]["name"], "코히런트");
    assert_eq!(family["stocks"][0]["valueKrw"], 750.0);
    assert!(family["stocks"][0]["targetWeight"].is_null());
    assert!(family["stocks"][0]["sector"].is_null());
    save(client, &admin, source_url, json!({"parent_id":4,"expected_parent_id":2,"expected_parent_symbol":"MRVL"}), "personal").await;
    save(client, &admin, source_url, json!({"parent_id":null,"expected_parent_id":4}), "personal").await;
    save(client, &admin, name_url, json!({"display_name":"","expected_display_name":"코히런트","expected_symbol":"COHR"}), "personal").await;
    let view = dashboard(client, &admin, "personal").await;
    let stocks = view["stocks"].as_array().unwrap();
    let source = stocks.iter().find(|s| s["id"] == 1).unwrap();
    assert_eq!(source["name"], "코히어런트");
    assert_eq!(source["sector"], "원래 분류");
    assert_eq!(source["targetWeight"], 8.0);
    assert_eq!(source["valueKrw"], 300.0);
    assert!(stocks.iter().any(|s| s["id"] == 2 && s["name"] == "Coherent" && s["valueKrw"] == 450.0));

    // 대표 종목을 다른 티커로 정정하면 원본의 연결과 다른 원장의 기존 티커는 보존한다.
    save(client, &member, "/api/stocks", json!({"stocks":[
        {"name":"Coherent","symbol":"COHR","asset_class":"equity","target_weight":4}
    ]}), "personal").await;
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let cfg: &AppConfig = client.rocket().state().unwrap();
    let user = auth::User::from_row(db.query_one_raw(auth::sql(db,
        "SELECT u.*, p.id AS portfolio_id FROM users u JOIN portfolios p ON p.user_id=u.id WHERE email=?",
        ["stock-admin@example.com".into()],
    )).await.unwrap().unwrap()).unwrap();
    let quote = crate::research::market_caps::TickerQuote {
        symbol: "NEW".into(), name: "새 종목".into(), price: 1.0, exchange: None, currency: None,
    };
    save_admin_ticker(db, cfg, &user, 2, &Some("COHR".into()), &quote).await.unwrap();
    let own = PortfolioDb::new(db.clone(), user.portfolio_id);
    assert_eq!(crate::model::load_stock(&own, 3).await.unwrap().unwrap().parent_id, Some(2));
    let view = dashboard(client, &member, "personal").await;
    assert_eq!(view["stocks"][0]["symbol"], "COHR");
    assert_eq!(view["stocks"][0]["targetWeight"], 4.0);
    let txn = own.begin().await.unwrap();
    assert!(matches!(crate::stock_catalog::lookup(&txn, "삼성증권", "코히런트 주식", None).await.unwrap(),
        crate::stock_catalog::Match::Unique(code) if code == "COHR"));
    txn.commit().await.unwrap();
}

#[tokio::test]
async fn classification_is_private_and_keeps_the_full_equity_denominator() {
    let (client, _dir, admin) = test_client(false).await;
    let viewer = login(&client, "viewer", "viewer@example.com").await;
    let sibling = login(&client, "sibling", "sibling@example.com").await;
    join(&client, &admin, &viewer).await;
    join(&client, &admin, &sibling).await;
    for who in [&viewer, &admin, &sibling] {
        save(&client, who, "/api/allocation/sectors",
            json!({"upsert":[{"name":"기술","target_weight":100}]}), "personal").await;
    }
    for who in [&admin, &sibling] {
        save(&client, who, "/api/stocks", json!({"stocks":[
            {"name":"공통","symbol":"XYZ","asset_class":"equity","sector":"기술","target_weight":15,
             "note":"비공개 메모","strategy_tags":["비공개"]},
            {"name":"비공개 관심종목","symbol":"WATCH","asset_class":"equity"}
        ]}), "personal").await;
        save(&client, who, "/api/holdings",
            json!({"holdings":[{"stock_id":1,"market_value":100},{"stock_id":2,"market_value":0,"quantity":0}]}), "personal").await;
    }
    let combined = dashboard(&client, &viewer, "combined").await;
    let stocks = combined["stocks"].as_array().unwrap();
    assert_eq!(stocks.len(), 1);
    assert_eq!(stocks[0]["valueKrw"], 200.0);
    for field in ["note","sector","targetWeight"] {
        assert!(stocks[0][field].is_null());
    }
    assert_eq!(stocks[0]["strategyTags"], json!([]));
    let id = &stocks[0]["id"];
    let classify = json!({"stocks":[{"id":id,"asset_class":"equity","target_weight":45,
        "sector_allocations":[{"sector":"기술","weight":75}],"sector_change_reason":"내 기준으로 분류"}]});
    assert_eq!(post(&client, &viewer, "/api/allocation/stocks", classify.clone(), "personal").await.0, Status::BadRequest);
    save(&client, &viewer, "/api/allocation/stocks", classify.clone(), "combined").await;
    assert_eq!(post(&client, &viewer, "/api/allocation/stocks", classify, "combined").await.0, Status::BadRequest);
    let q = json!({"query":"{ summary { sectorCoverage unclassifiedValue unclassifiedStockCount equityValue sectors { weightInEquity } } }"});
    let (_, body) = post(&client, &viewer, "/api/graphql", q, "combined").await;
    assert_eq!(body["data"]["summary"], json!({"sectorCoverage":75.0,"unclassifiedValue":50.0,
        "unclassifiedStockCount":1,"equityValue":200.0,"sectors":[{"weightInEquity":75.0}]}));
    assert_eq!(dashboard(&client, &viewer, "personal").await["stocks"], json!([]));
    assert_eq!(dashboard(&client, &admin, "combined").await["stocks"][0]["targetWeight"], 15.0);
    // 본인이 나중에 매수하면 분류를 그대로 활용하고, 한 종목으로 합산한다.
    save(&client, &viewer, "/api/holdings", json!({"holdings":[
        {"name":"공통","symbol":"XYZ","market_value":50}]}), "personal").await;
    let private = dashboard(&client, &viewer, "personal").await;
    assert_eq!(private["stocks"][0]["sector"], "기술");
    assert_eq!(private["stocks"][0]["valueKrw"], 50.0);
    assert_eq!(dashboard(&client, &viewer, "combined").await["stocks"][0]["valueKrw"], 250.0);
}

#[tokio::test]
async fn zero_balance_does_not_promote_family_classifications() {
    let (client, _dir, _) = test_client(false).await;
    check_zero_balance_classification(&client).await;
}

async fn check_zero_balance_classification(client: &Client) {
    let admin = login(client, "zero-admin", "zero-admin@example.com").await;
    let viewer = login(client, "zero-viewer", "zero-viewer@example.com").await;
    join(client, &admin, &viewer).await;
    save(client, &admin, "/api/holdings", json!({"holdings":[
        {"name":"가족 보유분","symbol":"ZERO","asset_class":"equity","market_value":100},
        {"name":"이름만 있는 종목","asset_class":"equity","market_value":75},
        {"name":"소수점 종목","symbol":"DUST","asset_class":"equity","market_value":25}
    ]}), "personal").await;
    let family = dashboard(client, &viewer, "combined").await;
    let allocations: Vec<_> = family["stocks"].as_array().unwrap().iter()
        .map(|s| json!({"id":s["id"],"asset_class":"equity","target_weight":15})).collect();
    save(client, &viewer, "/api/allocation/stocks", json!({"stocks":allocations}), "combined").await;

    let query = json!({"query":"{ summary { stockCount unheldStockCount holdingCount alerts { subject message } } stocks { name } holdings { id } }"});
    let (status, before) = post(client, &viewer, "/api/graphql", query.clone(), "personal").await;
    assert_eq!(status, Status::Ok);
    assert!(before.get("errors").is_none(), "{before}");
    let (status, result) = post(client, &viewer, "/api/holdings", json!({"holdings":[
        {"symbol":"ZERO","quantity":0,"market_value":0},
        {"name":"이름만 있는 종목","symbol":"NEW","quantity":null,"market_value":0},
        {"symbol":"DUST","quantity":1e-9,"market_value":0}
    ]}), "personal").await;
    assert_eq!(status, Status::Ok, "{result}");
    let saved = result["saved"].as_array().unwrap();
    assert_eq!(saved.len(), 3);
    let (_, after) = post(client, &viewer, "/api/graphql", query, "personal").await;
    assert_eq!(after, before, "빈 잔고로 개인 관심 종목과 알림이 바뀌면 안 된다");
    let path = "/api/allocation/family-classifications";
    let list = client.get(path).cookie(viewer.clone()).dispatch().await.into_json::<Vec<Value>>().await.unwrap();
    assert_eq!(list.len(), 3);
    let combined = dashboard(client, &viewer, "combined").await;
    assert_eq!(combined["summary"]["holdingCount"], 3);
    assert_eq!(combined["stocks"].as_array().unwrap().len(), 3);
    assert!(combined["stocks"].as_array().unwrap().iter().all(|s| s["targetWeight"] == 15.0));
    let zero = list.iter().find(|s| s["symbol"] == "ZERO").unwrap();
    assert_eq!(remove(client, &viewer, &format!("{path}/{}", zero["id"])).await, Status::NoContent);
    assert_eq!(dashboard(client, &admin, "personal").await["summary"]["totalValue"], 200.0);

    // 같은 잔고에 수량만 생겨도 분류를 유지한 채 전환하고, 매도 후에는 관심 종목으로 남긴다.
    let id = saved.iter().find(|h| h["name"] == "이름만 있는 종목").unwrap()["id"].as_i64().unwrap();
    for quantity in [0.5, 0.0] {
        save(client, &viewer, "/api/holdings", json!({"holdings":[{"id":id,"quantity":quantity}]}), "personal").await;
        let personal = dashboard(client, &viewer, "personal").await;
        assert_eq!(personal["stocks"].as_array().unwrap().len(), 1);
        assert_eq!(personal["stocks"][0]["targetWeight"], 15.0);
        assert_eq!(personal["summary"]["holdingCount"], 1);
    }

    // 수량이 경계값에 걸려도 시세 갱신으로 평가액이 생기면 보유분이다.
    save(client, &viewer, "/api/market-data", json!({"prices":[{"symbol":"DUST","price":1e9}]}), "personal").await;
    let personal = dashboard(client, &viewer, "personal").await;
    assert_eq!(personal["stocks"].as_array().unwrap().len(), 2);
    assert_eq!(personal["summary"]["totalValue"], 1.0);
}

#[tokio::test]
async fn family_settings_edit_only_my_strategy_and_reject_ledger_fields() {
    let (client, _dir, admin) = test_client(false).await;
    let member = login(&client, "member", "member@example.com").await;
    join(&client, &admin, &member).await;
    let url = "/api/strategy/settings";
    save(&client, &admin, url, json!({"notes":"관리자 전략"}), "personal").await;
    save(&client, &member, url, json!({"notes":"# 장기 투자","strategy_revised_at":"2026-01-01",
        "single_holding_max_weight":20,"rebalance_band_pp":2.5}), "combined").await;
    for bad in [json!({"valuation_date":"2026-01-02"}), json!({"portfolio_id":0}),
        json!({"notes":"저장 금지","rebalance_band_pp":-1}), json!({"strategy_revised_at":"2026-02-31"})] {
        assert_eq!(post(&client, &member, url, bad, "combined").await.0, Status::BadRequest);
    }
    let q = json!({"query":"{summary {settings {notes strategyRevisedAt rebalanceBandPp}} strategy {settings {notes}}}"});
    for view in ["personal","combined"] {
        let (_, res) = post(&client, &member, "/api/graphql", q.clone(), view).await;
        assert_eq!(res["data"]["summary"]["settings"], json!({"notes":"# 장기 투자","strategyRevisedAt":"2026-01-01","rebalanceBandPp":2.5}));
        assert_eq!(res["data"]["strategy"]["settings"]["notes"], "# 장기 투자");
        let (_, res) = post(&client, &admin, "/api/graphql", q.clone(), view).await;
        assert_eq!(res["data"]["summary"]["settings"]["notes"], "관리자 전략");
    }
}

#[tokio::test]
async fn login_state_logout_and_anonymous_access() {
    let (client, _dir, session) = test_client(false).await;
    for url in ["/api/graphql?query=%7Bstocks%7Bid%7D%7D", "/api/integrations/kb"] {
        assert_eq!(client.get(url).dispatch().await.status(), Status::Unauthorized);
    }
    assert_eq!(
        client
            .post("/api/accounts")
            .header(ContentType::JSON)
            .body("{}")
            .dispatch()
            .await
            .status(),
        Status::Unauthorized
    );
    assert_eq!(client.post("/mcp").dispatch().await.status(), Status::Unauthorized);
    let start = client.get("/api/auth/google").dispatch().await;
    let redirect = reqwest::Url::parse(start.headers().get_one("Location").unwrap()).unwrap();
    let params: std::collections::HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(redirect.host_str(), Some("accounts.google.com"));
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["redirect_uri"], "http://localhost:8000/api/auth/google/callback");
    assert_eq!(
        client
            .get("/api/auth/google/callback?state=wrong&error=access_denied")
            .dispatch()
            .await
            .status(),
        Status::BadRequest
    );
    assert_eq!(
        client
            .get(format!(
                "/api/auth/google/callback?state={}&error=access_denied",
                params["state"]
            ))
            .dispatch()
            .await
            .status(),
        Status::SeeOther
    );
    assert_eq!(
        client
            .post("/api/auth/logout")
            .cookie(session.clone())
            .dispatch()
            .await
            .status(),
        Status::NoContent
    );
    assert_eq!(
        client
            .get("/api/integrations/kb")
            .cookie(session)
            .dispatch()
            .await
            .status(),
        Status::Unauthorized
    );
}

async fn issue_mcp(client: &Client, who: &Session, family_read: bool) -> String {
    let path = if family_read { "/api/auth/mcp-token?family_read=true" } else { "/api/auth/mcp-token" };
    let res = client.post(path).cookie(who.clone()).dispatch().await;
    assert_eq!(res.status(), Status::Ok);
    let body = res.into_json::<Value>().await.unwrap();
    assert_eq!(body["family_read"], family_read);
    body["token"].as_str().unwrap().to_owned()
}

async fn mcp_request(client: &Client, token: &str, method: &str, params: Value) -> Value {
    let res = client.post("/mcp")
        .header(Header::new("Authorization", format!("Bearer {token}")))
        .body(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())
        .dispatch().await;
    assert_eq!(res.status(), Status::Ok);
    res.into_json::<Value>().await.unwrap()["result"].clone()
}

async fn mcp_data(client: &Client, token: &str, name: &str) -> Value {
    let result = mcp_request(client, token, "tools/call", json!({"name":name})).await;
    assert_eq!(result["isError"], false, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn mcp_family_reads_are_opt_in_and_omit_accounts_and_private_strategy() {
    let (client, _dir, admin) = test_client(false).await;
    let member = login(&client, "member", "member@example.com").await;
    join(&client, &admin, &member).await;
    for (who, units, theme) in [(&admin, 1.5, "관리자 분류"), (&member, 2.25, "구성원 분류")] {
        save(&client, who, "/api/accounts", json!({"accounts":[
            {"company":"개인 증권사","account_number":"private-account","account_type":"isa"}
        ]}), "personal").await;
        save(&client, who, "/api/allocation/sectors", json!({"upsert":[{"name":theme,"target_weight":100}]}), "personal").await;
        save(&client, who, "/api/holdings", json!({"holdings":[
            {"name":"공통","symbol":"AAA","quantity":units,"price":100,"asset_class":"equity","sector":theme,
             "account_id":1,"note":"개인 종목 메모"}
        ]}), "personal").await;
    }
    save(&client, &admin, "/api/holdings", json!({"holdings":[
        {"name":"독자 보유","symbol":"BBB","quantity":2,"price":100,"asset_class":"equity","sector":"관리자 분류"},
        {"name":"수량 미상","symbol":"CCC","market_value":50,"asset_class":"equity"}
    ]}), "personal").await;
    save(&client, &member, "/api/holdings", json!({"holdings":[
        {"name":"수량 미상","symbol":"CCC","quantity":3,"price":5,"asset_class":"equity"}
    ]}), "personal").await;
    let token = issue_mcp(&client, &member, false).await;
    let tools = mcp_request(&client, &token, "tools/list", json!({})).await;
    for name in ["list_family_positions", "get_family_portfolio_summary"] {
        assert!(!tools["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == name));
        let blocked = mcp_request(&client, &token, "tools/call", json!({"name":name})).await;
        assert_eq!(blocked["isError"], true);
    }
    let token = issue_mcp(&client, &member, true).await;
    let progress = mcp_data(&client, &token, "get_onboarding_status").await;
    assert_eq!(progress["scope"], "personal");
    assert_eq!(progress["missing_benchmark_sectors"], json!(["구성원 분류"]));
    let mine = mcp_data(&client, &token, "list_my_positions").await;
    assert_eq!(mine["count"], 2);
    assert_eq!(mine["positions"][0]["quantity"], 2.25);
    let family = mcp_data(&client, &token, "list_family_positions").await;
    assert_eq!(family["scope"], "family");
    assert_eq!(family["member_count"], 2);
    assert_eq!(family["count"], 3);
    let rows = &family["positions"];
    assert_eq!(rows[0]["quantity"], 3.75);
    assert_eq!(rows[0]["my_quantity"], 2.25);
    assert_eq!(rows[1]["my_quantity"], 0.0);
    assert_eq!(rows[2]["quantity"], Value::Null);
    assert_eq!(rows[2]["known_quantity"], 3.0);
    assert_eq!(rows[2]["quantity_complete"], false);
    assert_eq!(rows[2]["my_quantity"], 3.0);
    let summary = mcp_data(&client, &token, "get_family_portfolio_summary").await;
    assert_eq!(summary["total_value"], 640.0);
    assert_eq!(summary["sectors"][0]["name"], "구성원 분류");
    assert_eq!(summary["sectors"][0]["current_value"], 375.0);
    for data in [family, summary, progress] {
        for forbidden in ["@example.com", "private-account", "개인 증권사", "개인 종목 메모", "관리자 분류"] {
            assert!(!data.to_string().contains(forbidden), "{data}");
        }
    }
    assert_eq!(mcp_data(&client, &token, "get_portfolio_summary").await["total_value"], 240.0);
}

async fn remove(client: &Client, who: &Session, url: &str) -> Status {
    client.delete(url).cookie(who.clone()).dispatch().await.status()
}

#[tokio::test]
async fn family_management_controls_membership_without_moving_ledgers() {
    let (client, _dir, _) = test_client(false).await;
    check_management(&client).await;
}

async fn check_management(client: &Client) {
    let admin = login(client, "admin", "admin@example.com").await;
    let next = login(client, "next", "next@example.com").await;
    let reader = login(client, "reader", "reader@example.com").await;
    let outsider = login(client, "outsider", "outsider@example.com").await;
    let id = |u: Value| u["user"]["id"].as_i64().unwrap();
    let admin_id = id(session_info(client, &admin).await);
    let next_id = id(session_info(client, &next).await);
    let reader_id = id(session_info(client, &reader).await);
    let outsider_id = id(session_info(client, &outsider).await);
    for who in [&admin, &next, &reader] {
        save(client, who, "/api/holdings",
            json!({"holdings":[{"name":"자산","asset_class":"cash","market_value":100}]}), "personal").await;
    }
    for who in [&admin, &next] {
        let invitation = json!({"email":"next@example.com"});
        assert_eq!(post(client, &admin, "/api/family/invitations", invitation, "personal").await.0, Status::Created);
        let pending = session_info(client, &admin).await;
        let url = format!("/api/family/invitations/{}", pending["sent_invitations"][0]["id"]);
        assert_eq!(remove(client, &outsider, &url).await, Status::NotFound);
        assert_eq!(remove(client, who, &url).await, Status::NoContent);
        assert_eq!(session_info(client, &next).await["invitations"], json!([]));
    }
    join(client, &admin, &next).await;
    join(client, &admin, &reader).await;
    let token = issue_mcp(client, &reader, true).await;
    assert_eq!(mcp_data(client, &token, "get_family_portfolio_summary").await["total_value"], 300.0);
    let transfer = format!("/api/family/transfer/{next_id}");
    let leave = "/api/family/leave";
    let kick = format!("/api/family/members/{reader_id}");
    assert_eq!(post(client, &admin, leave, json!({}), "personal").await.0, Status::Conflict);
    assert_eq!(post(client, &reader, &transfer, json!({}), "personal").await.0, Status::Forbidden);
    assert_eq!(post(client, &admin, &format!("/api/family/transfer/{outsider_id}"), json!({}), "personal").await.0, Status::Conflict);
    assert_eq!(remove(client, &next, &kick).await, Status::Forbidden);
    assert_eq!(remove(client, &outsider, &kick).await, Status::Conflict);
    assert_eq!(post(client, &admin, "/api/family/invitations", json!({"email":"outsider@example.com"}), "personal").await.0, Status::Created);
    assert_eq!(post(client, &admin, &transfer, json!({}), "personal").await.0, Status::NoContent);
    assert_eq!(session_info(client, &outsider).await["invitations"], json!([]));
    assert_eq!(session_info(client, &reader).await["user"]["parent_id"], next_id);
    assert_eq!(session_info(client, &next).await["user"]["parent_id"], Value::Null);
    assert_eq!(session_info(client, &admin).await["user"]["parent_id"], next_id);
    assert_eq!(dashboard(client, &reader, "combined").await["summary"]["totalValue"], 300.0);
    assert_eq!(remove(client, &admin, &kick).await, Status::Forbidden);
    assert_eq!(remove(client, &next, &kick).await, Status::NoContent);
    assert_eq!(dashboard(client, &reader, "combined").await["summary"]["totalValue"], 100.0);
    assert_eq!(mcp_request(client, &token, "tools/call", json!({"name":"list_family_positions"})).await["isError"], true);
    assert_eq!(mcp_data(client, &token, "get_portfolio_summary").await["total_value"], 100.0);
    assert_eq!(post(client, &admin, leave, json!({}), "personal").await.0, Status::NoContent);
    assert_eq!(dashboard(client, &next, "combined").await["summary"]["totalValue"], 100.0);
    assert_eq!(id(session_info(client, &admin).await), admin_id);
    assert_eq!(session_info(client, &admin).await["user"]["parent_id"], Value::Null);
}

async fn templates(client: &Client, who: &Session) -> Vec<Value> {
    let res = client.get("/api/strategy/templates").cookie(who.clone()).dispatch().await;
    assert_eq!(res.status(), Status::Ok);
    assert_eq!(res.headers().get_one("Cache-Control"), Some("no-store"));
    res.into_json().await.unwrap()
}

#[tokio::test]
async fn only_explicit_snapshots_can_be_copied_by_current_family() {
    let (client, _dir, _) = test_client(false).await;
    check_templates(&client).await;
}

async fn check_templates(client: &Client) {
    let a = login(client, "recipient", "recipient@example.com").await;
    let b = login(client, "author", "author@example.com").await;
    let other = login(client, "unrelated", "unrelated@example.com").await;
    let share = "/api/family/strategy";
    let copy = "/api/strategy/copy";
    let settings = "/api/strategy/settings";
    assert_eq!(post(client, &b, share, json!({}), "personal").await.0, Status::Conflict);
    let examples = templates(client, &b).await;
    assert_eq!(examples.len(), 1);
    save(client, &b, copy, json!({"revision":examples[0]["revision"]}), "personal").await;
    let initial = dashboard(client, &b, "personal").await;
    assert_eq!(initial["stocks"], json!([]));
    assert_eq!(initial["accounts"], json!([]));
    assert_eq!(initial["strategy"]["sectors"].as_array().unwrap().len(), 13);
    save(client, &b, settings, json!({"title":"비공개 제목","notes":"공유할 원칙","strategy_revised_at":"2026-02-03",
        "rebalance_band_pp":2.5}), "personal").await;
    save(client, &a, settings, json!({"title":"내 제목","notes":"기존 원칙","strategy_revised_at":"2025-01-01"}), "personal").await;
    save(client, &a, "/api/allocation/sectors", json!({"upsert":[{"name":"기존 섹터","target_weight":20}]}), "personal").await;
    save(client, &b, "/api/stocks", json!({"stocks":[
        {"name":"가족 종목","symbol":"ABC","asset_class":"equity","sector":"AI Infrastructure",
         "target_weight":18,"note":"개인 메모","strategy_tags":["내 태그"]},
        {"name":"관심 종목","symbol":"PRIVATE","asset_class":"equity","sector":"Robotics / Physical AI"}
    ]}), "personal").await;
    save(client, &b, "/api/holdings", json!({"holdings":[{"stock_id":1,"quantity":42,"market_value":123456789}]}), "personal").await;
    join(client, &a, &b).await;
    assert_eq!(templates(client, &a).await.len(), 1);
    assert_eq!(post(client, &b, share, json!({}), "combined").await.0, Status::NoContent);
    let first = templates(client, &a).await.remove(0);
    assert_eq!(first["author"], "author@example.com");
    assert_eq!(first["mine"], false);
    assert_eq!(first["strategy"]["stocks"], json!([]));
    assert!(first["strategy"]["settings"].get("notes").is_none());
    assert!(first["strategy"]["settings"].get("strategy_revised_at").is_none());
    assert_eq!(templates(client, &other).await.len(), 1);
    let stale = json!({"revision":first["revision"]});
    for who in [&other, &b] {
        assert_eq!(post(client, who, copy, stale.clone(), "combined").await.0, Status::Conflict);
    }
    let yes = json!({"include_notes":true,"include_stocks":true});
    assert_eq!(post(client, &b, share, yes.clone(), "personal").await.0, Status::NoContent);
    assert_eq!(post(client, &a, copy, stale, "combined").await.0, Status::Conflict);
    save(client, &b, settings, json!({"notes":"다음 버전"}), "personal").await;
    let second = templates(client, &a).await.remove(0);
    assert_eq!(second["strategy"]["stocks"].as_array().unwrap().len(), 1);
    assert_eq!(second["strategy"]["settings"]["notes"], "공유할 원칙");
    for secret in ["비공개 제목","개인 메모","내 태그","PRIVATE","quantity","123456789","accounts","fx_rates","valuation_date"] {
        assert!(!second.to_string().contains(secret), "{secret}");
    }

    // 받는 사람도 본문·종목 적용을 별도로 선택한다. 원장마다 다른 섹터 ID를 이름으로 매칭한다.
    let query = json!({"query":"{ strategy { settings { title notes strategyRevisedAt rebalanceBandPp } sectorGroups { sectors } } }"});
    save(client, &a, copy, json!({"revision":second["revision"]}), "personal").await;
    let (_, saved) = post(client, &a, "/api/graphql", query.clone(), "combined").await;
    assert_eq!(saved["data"]["strategy"]["settings"], json!({"title":"내 제목","notes":"기존 원칙","strategyRevisedAt":"2025-01-01","rebalanceBandPp":2.5}));
    assert_eq!(saved["data"]["strategy"]["sectorGroups"].as_array().unwrap().len(), 2);
    assert!(dashboard(client, &a, "combined").await["stocks"][0]["sector"].is_null());
    let mut selected = yes.clone();
    selected["revision"] = second["revision"].clone();
    let (status, result) = post(client, &a, copy, selected.clone(), "combined").await;
    assert_eq!(status, Status::Ok, "{result}");
    assert_eq!(result["stocks_copied"], 1);
    assert!(result["warnings"][0].as_str().unwrap().contains("120.00%"));
    let personal = dashboard(client, &a, "personal").await;
    assert_eq!(personal["stocks"], json!([]));
    assert_eq!(personal["strategy"]["sectors"].as_array().unwrap().len(), 14);
    let current = dashboard(client, &a, "combined").await;
    assert_eq!(current["stocks"][0]["sector"], "AI Infrastructure");
    assert_eq!(current["stocks"][0]["targetWeight"], 18.0);
    assert_eq!(remove(client, &b, share).await, Status::NoContent);
    assert_eq!(post(client, &a, copy, selected, "personal").await.0, Status::Conflict);
    let (_, saved) = post(client, &a, "/api/graphql", query, "personal").await;
    assert_eq!(saved["data"]["strategy"]["settings"]["notes"], "공유할 원칙");
    assert_eq!(saved["data"]["strategy"]["settings"]["strategyRevisedAt"], "2026-02-03");
    for who in [&a, &b] {
        assert_eq!(post(client, who, share, yes.clone(), "personal").await.0, Status::NoContent);
    }
    assert_eq!(templates(client, &a).await.len(), 3);
    assert_eq!(post(client, &b, "/api/family/leave", json!({}), "personal").await.0, Status::NoContent);
    join(client, &a, &b).await;
    assert_eq!(templates(client, &b).await.len(), 1);
}

#[tokio::test]
async fn saved_family_classifications_can_be_cleared_but_not_after_watchlist_promotion() {
    let (client, _dir, admin) = test_client(false).await;
    let viewer = login(&client, "mapper", "mapper@example.com").await;
    join(&client, &admin, &viewer).await;
    save(&client, &viewer, "/api/allocation/sectors", json!({"upsert":[
        {"name":"분류","benchmark_etfs":["XCLAS"]},{"name":"삭제 예정"}
    ]}), "personal").await;
    save(&client, &admin, "/api/holdings", json!({"holdings":[
        {"name":"테스트 A","symbol":"MAPA","asset_class":"equity","market_value":300},
        {"name":"테스트 B","symbol":"MAPB","asset_class":"equity","market_value":200}
    ]}), "personal").await;
    let all = dashboard(&client, &viewer, "combined").await;
    save(&client, &viewer, "/api/allocation/stocks", json!({"stocks":[
        {"id":all["stocks"][0]["id"],"asset_class":"equity","sector":"분류","target_weight":12,"sector_change_reason":"내 기준"},
        {"id":all["stocks"][1]["id"],"asset_class":"equity","sector":"삭제 예정","sector_change_reason":"내 기준"}
    ]}), "combined").await;
    save(&client, &viewer, "/api/holdings", json!({"holdings":[
        {"symbol":"MAPA","quantity":0,"market_value":0}
    ]}), "personal").await;
    assert_eq!(post(&client, &viewer, "/api/family/leave", json!({}), "personal").await.0, Status::NoContent);
    let alone = dashboard(&client, &viewer, "combined").await;
    assert_eq!(alone["stocks"], json!([]));
    assert_eq!(alone["summary"]["holdingCount"], 0);
    let path = "/api/allocation/family-classifications";
    let list = client.get(path).cookie(viewer.clone()).dispatch().await.into_json::<Vec<Value>>().await.unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["symbol"], "MAPA");
    assert_eq!(list[1]["sector_allocations"], json!([{"sector":"삭제 예정","weight":100.0}]));
    let url = format!("{path}/{}", list[1]["id"]);
    assert_eq!(remove(&client, &admin, &url).await, Status::Conflict);
    assert_eq!(remove(&client, &viewer, &url).await, Status::NoContent);
    assert_eq!(remove(&client, &viewer, &url).await, Status::Conflict);
    save(&client, &viewer, "/api/allocation/sectors", json!({"delete_ids":[2]}), "personal").await;
    crate::research::cache_test_fund("XCLAS", b"Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nMAPA,Example,Equity,NASDAQ,20\n").await;
    save(&client, &viewer, "/api/sectors/1/watchlist", json!({"etf":"XCLAS","symbol":"MAPA"}), "personal").await;
    assert_eq!(remove(&client, &viewer, &format!("{path}/{}", list[0]["id"])).await, Status::Conflict);
    let mine = dashboard(&client, &viewer, "personal").await;
    assert_eq!(mine["stocks"][0]["targetWeight"], 12.0);
    assert_eq!(mine["stocks"][0]["sector"], "분류");
    assert_eq!(dashboard(&client, &admin, "personal").await["summary"]["holdingCount"], 2);
}
