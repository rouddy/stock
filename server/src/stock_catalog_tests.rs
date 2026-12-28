//! 서로 다른 원장의 가족 관리자와 시스템 관리자로 공통 종목 관리 API를 검증한다.
use super::*;

const LIST: &str = "/api/admin/stock-catalog";
const ALIASES: &str = "/api/admin/stock-aliases";

async fn catalog(client: &Client, user: &Session) -> Value {
    let response = client.get(LIST).cookie(user.clone()).dispatch().await;
    assert_eq!(response.status(), Status::Ok);
    response.into_json().await.unwrap()
}

async fn delete(client: &Client, user: &Session, path: &str, expected: &Value) -> Status {
    client
        .delete(path)
        .cookie(user.clone())
        .header(ContentType::JSON)
        .body(json!({"expected":expected}).to_string())
        .dispatch()
        .await
        .status()
}

async fn update(client: &Client, user: &Session, path: &str, expected: &Value, value: &Value) -> Status {
    post(
        client,
        user,
        path,
        json!({"expected":expected, "value":value}),
        "combined",
    )
    .await
    .0
}

fn master(list: &Value, symbol: &str) -> Value {
    list["masters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["symbol"] == symbol)
        .unwrap()
        .clone()
}

#[tokio::test]
async fn system_admin_manages_catalog_without_changing_private_portfolios() {
    let (client, _dir, owner) = test_client(false).await;
    check_catalog(&client, &owner).await;
}

pub(super) async fn check_catalog(client: &Client, owner: &Session) {
    let sys = login(client, "stock-admin", "Stock-Admin@example.com").await;
    let personal = login(client, "catalog-self", "catalog-self@example.com").await;
    let other = login(client, "catalog-other", "catalog-other@example.com").await;
    let member = login(client, "catalog-member", "catalog-member@example.com").await;
    join(client, &personal, &member).await;
    // 가족 구성원이 되어도 시스템 권한은 유지된다. 가족 대표와 기본 원장 소유자에게는 없다.
    join(client, &personal, &sys).await;
    assert_eq!(client.get(LIST).dispatch().await.status(), Status::Unauthorized);
    assert_eq!(session_info(client, &sys).await["is_system_admin"], true);
    assert_eq!(
        client
            .post(ALIASES)
            .cookie(sys.clone())
            .header(ContentType::JSON)
            .header(Header::new("Origin", "https://foreign.example.com"))
            .body("{}")
            .dispatch()
            .await
            .status(),
        Status::Forbidden
    );
    assert_eq!(
        client
            .get("/api/admin/stocks")
            .cookie(sys.clone())
            .dispatch()
            .await
            .status(),
        Status::Forbidden
    );
    for who in [owner, &personal, &other, &member] {
        assert_eq!(session_info(client, who).await["is_system_admin"], false);
        assert_eq!(
            client.get(LIST).cookie(who.clone()).dispatch().await.status(),
            Status::Forbidden
        );
        for path in ["/api/admin/stock-masters/1", ALIASES] {
            assert_eq!(
                post(client, who, path, json!({"is_system_admin":true}), "personal")
                    .await
                    .0,
                Status::Forbidden
            );
            assert_eq!(delete(client, who, path, &Value::Null).await, Status::Forbidden);
        }
    }
    for (who, name, target) in [(&personal, "종목 A", 7), (&other, "개인 원본명", 12)] {
        save(
            client,
            who,
            "/api/allocation/sectors",
            json!({"upsert":[{"name":"개인 분류"}]}),
            "personal",
        )
        .await;
        save(client, who, "/api/stocks", json!({"stocks":[
            {"name":name,"symbol":"CATX","asset_class":"equity","sector":"개인 분류","target_weight":target,"note":"개인 메모"},
            {"name":"내 별칭","asset_class":"equity"}
        ]}), "personal").await;
    }
    save(
        client,
        &personal,
        "/api/admin/stocks/2/parent",
        json!({"parent_id":1,"expected_parent_id":null,"expected_parent_symbol":"CATX"}),
        "personal",
    )
    .await;
    save(
        client,
        &personal,
        "/api/holdings",
        json!({"holdings":[{"stock_id":1,"quantity":3,"market_value":300}]}),
        "personal",
    )
    .await;

    let db: &DatabaseConnection = client.rocket().state().unwrap();
    db.execute_unprepared("INSERT INTO stock_master(name,symbol) VALUES ('종목 B','CATY')")
        .await
        .unwrap();
    db.execute_unprepared(
        "INSERT INTO stock_aliases(broker,alias_name,stock_master_id)
        SELECT 'KB증권','공유 원본',id FROM stock_master WHERE symbol IN ('CATX','CATY')",
    )
    .await
    .unwrap();
    let list = catalog(client, &sys).await;
    for private in [
        "개인 원본명",
        "내 별칭",
        "개인 분류",
        "개인 메모",
        "portfolio_id",
        "catalog-self@example.com",
    ] {
        assert!(!list.to_string().contains(private));
    }
    let a = master(&list, "CATX");
    let b = master(&list, "CATY");
    let a_url = format!("/api/admin/stock-masters/{}", a["id"]);
    let b_url = format!("/api/admin/stock-masters/{}", b["id"]);
    assert_eq!(a["in_use"], true);
    assert_eq!(b["in_use"], false);
    let aliases = list["aliases"].as_array().unwrap();
    let source = aliases.iter().find(|r| r["symbol"] == "CATX").unwrap();
    let sibling = aliases.iter().find(|r| r["symbol"] == "CATY").unwrap();
    assert_eq!(source["ambiguous"], true);
    // DB가 같은 키로 비교하는 대소문자 변경도 오래된 삭제 요청으로 덮어쓰지 않는다.
    let mut old_key = source.clone();
    old_key["broker"] = json!("kb증권");
    assert_eq!(delete(client, &sys, ALIASES, &old_key).await, Status::Conflict);
    assert_eq!(delete(client, &sys, &b_url, &b).await, Status::Conflict);
    assert_eq!(update(client, &sys, ALIASES, source, sibling).await, Status::Conflict);
    let mut invalid = source.clone();
    invalid["symbol"] = json!("이전티커");
    assert_eq!(update(client, &sys, ALIASES, source, &invalid).await, Status::Conflict);
    invalid["stock_master_id"] = json!(991199);
    assert_eq!(update(client, &sys, ALIASES, source, &invalid).await, Status::Conflict);
    invalid["alias_name"] = json!("  ");
    assert_eq!(
        update(client, &sys, ALIASES, source, &invalid).await,
        Status::BadRequest
    );

    // 3개 키를 함께 바꿔도 다른 티커의 동명 별칭을 보존한다.
    let updated = json!({"broker":"","alias_name":"새 별칭","stock_master_id":b["id"],"symbol":"CATY"});
    assert_eq!(update(client, &sys, ALIASES, source, &updated).await, Status::NoContent);
    assert_eq!(delete(client, &sys, ALIASES, source).await, Status::Conflict);
    let list = catalog(client, &sys).await;
    assert!(
        list["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["symbol"] == "CATY" && r["broker"] == "KB증권" && r["ambiguous"] == false)
    );
    let txn = PortfolioDb::default_portfolio(db.clone()).begin().await.unwrap();
    assert!(
        matches!(crate::stock_catalog::lookup(&txn, "증권사", "새 별칭", None).await.unwrap(),
        crate::stock_catalog::Match::Unique(symbol) if symbol == "CATY")
    );
    txn.commit().await.unwrap();

    assert_eq!(delete(client, &sys, &a_url, &a).await, Status::Conflict);
    let mut changed = json!({"name":"새 표준명", "symbol":"caty.O", "exchange":" NYSE "});
    assert_eq!(update(client, &sys, &a_url, &a, &changed).await, Status::Conflict);
    changed["symbol"] = json!("  ");
    assert_eq!(update(client, &sys, &a_url, &a, &changed).await, Status::BadRequest);
    changed["symbol"] = json!("catz");
    assert_eq!(update(client, &sys, &a_url, &a, &changed).await, Status::NoContent);
    assert_eq!(update(client, &sys, &a_url, &a, &changed).await, Status::Conflict);
    let saved = master(&catalog(client, &sys).await, "CATZ");
    assert_eq!(saved["id"], a["id"]);
    assert_eq!(saved["exchange"], "NYSE");
    assert_eq!(delete(client, &sys, &a_url, &saved).await, Status::Conflict);
    // 관심종목 추가는 확인된 시세 정보를 받아도 이미 편집한 공통 종목을 덮어쓰지 않는다.
    let member_id = session_info(client, &member).await["user"]["id"].as_i64().unwrap();
    let portfolio = PortfolioDb::new(db.clone(), member_id);
    assert!(
        crate::ops::add_watch_stock(&portfolio, "CATZ", "시세 제공자 명칭", Some("NASDAQ"))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(master(&catalog(client, &sys).await, "CATZ"), saved);
    assert!(
        crate::ops::add_watch_stock(&portfolio, "CATW", "신규 종목", Some("KOSPI"))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(master(&catalog(client, &sys).await, "CATW")["exchange"], "KOSPI");
    for (who, name, target) in [(&personal, "새 표준명", 7.0), (&other, "개인 원본명", 12.0)] {
        let data = dashboard(client, who, "personal").await;
        let row = data["stocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == 1)
            .unwrap();
        assert_eq!(row["name"], name);
        assert_eq!(row["symbol"], "CATZ");
        assert_eq!(row["note"], "개인 메모");
        assert_eq!(row["sector"], "개인 분류");
        assert_eq!(row["targetWeight"], target);
    }
    assert_eq!(
        dashboard(client, &personal, "personal").await["summary"]["totalValue"],
        300.0
    );
    assert_eq!(delete(client, &sys, ALIASES, &updated).await, Status::NoContent);
    assert_eq!(delete(client, &sys, ALIASES, sibling).await, Status::NoContent);
    assert_eq!(delete(client, &sys, &b_url, &b).await, Status::NoContent);
    assert_eq!(delete(client, &sys, &b_url, &b).await, Status::Conflict);
    assert!(
        catalog(client, &sys).await["masters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["symbol"] != "CATY")
    );
    assert_eq!(
        post(client, &sys, "/api/family/leave", json!({}), "personal").await.0,
        Status::NoContent
    );
}

#[tokio::test]
async fn s08_only_system_admin_can_create_and_restore_suspended_aliases() {
    let (client, _dir, owner) = test_client(false).await;
    check_alias_control(&client, &owner).await;
}

pub(super) async fn check_alias_control(client: &Client, owner: &Session) {
    let sys = login(client, "stock-admin", "stock-admin@example.com").await;
    let user = login(client, "scoped-stock", "scoped@example.com").await;
    save(
        client,
        &user,
        "/api/stocks",
        json!({"stocks":[
            {"name":"검증 종목","symbol":"SCOPE","asset_class":"equity"},
            {"name":"개인 별칭","asset_class":"equity"}
        ]}),
        "personal",
    )
    .await;
    let a = master(&catalog(client, &sys).await, "SCOPE");
    let new =
        json!({"broker":"", "alias_name":"별칭 추가","stock_master_id":a["id"],"symbol":"SCOPE"});
    let path = "/api/admin/stock-aliases/create";
    assert_eq!(
        post(client, owner, path, new.clone(), "personal").await.0,
        Status::Forbidden
    );
    let link = json!({"parent_id":1,"expected_parent_symbol":"SCOPE","share_broker":""});
    assert_eq!(
        post(
            client,
            &user,
            "/api/admin/stocks/2/parent",
            link,
            "personal"
        )
        .await
        .0,
        Status::Forbidden
    );
    assert_eq!(
        post(client, &sys, path, new.clone(), "personal").await.0,
        Status::NoContent
    );
    assert_eq!(
        post(client, &sys, path, new.clone(), "personal").await.0,
        Status::Conflict
    );
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let txn = PortfolioDb::default_portfolio(db.clone())
        .begin()
        .await
        .unwrap();
    assert!(
        matches!(crate::stock_catalog::lookup(&txn, "KB증권", "별칭 추가", None).await.unwrap(),
        crate::stock_catalog::Match::Unique(symbol) if symbol == "SCOPE")
    );
    txn.commit().await.unwrap();
    let mut revised = new.clone();
    revised["broker"] = json!("KB증권");
    assert_eq!(
        update(client, &sys, ALIASES, &new, &revised).await,
        Status::NoContent
    );
    assert_eq!(
        delete(client, &sys, ALIASES, &revised).await,
        Status::NoContent
    );
    let txn = PortfolioDb::default_portfolio(db.clone())
        .begin()
        .await
        .unwrap();
    crate::stock_catalog::confirm_listing(&txn.conn, "SCOPE", "별칭 추가", None)
        .await
        .unwrap();
    crate::stock_catalog::publish_alias(
        &txn.conn,
        "KB증권",
        "별칭 추가",
        a["id"].as_i64().unwrap(),
        "broker",
    )
    .await
    .unwrap();
    assert!(matches!(
        crate::stock_catalog::lookup(&txn, "KB증권", "별칭 추가", None)
            .await
            .unwrap(),
        crate::stock_catalog::Match::Missing
    ));
    txn.commit().await.unwrap();
    let list = catalog(client, &sys).await;
    assert_eq!(list["events"][0]["action"], "stop");
    assert_eq!(
        post(client, &sys, path, revised, "personal").await.0,
        Status::NoContent
    );
    let list = catalog(client, &sys).await;
    assert_eq!(list["events"][0]["action"], "share");
    assert_eq!(list["events"][0]["source"], "admin");
}
