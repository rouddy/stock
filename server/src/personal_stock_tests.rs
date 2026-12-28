//! 개인 정정 API는 가족 관리자가 아닌 사람도 본인 원장에 한해서 사용한다.
use super::*;

async fn list(client: &Client, user: &Session) -> Vec<Value> {
    client
        .get("/api/me/stocks")
        .cookie(user.clone())
        .header(Header::new("X-Portfolio-View", "combined"))
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap()
}

fn row(rows: &[Value], id: i64) -> &Value {
    rows.iter().find(|r| r["id"] == id).unwrap()
}

#[tokio::test]
async fn s05_member_can_split_and_correct_only_their_own_accounts() {
    let (client, _dir, admin) = test_client(false).await;
    let member = login(&client, "own", "own@example.com").await;
    join(&client, &admin, &member).await;
    assert_eq!(
        client.get("/api/me/stocks").dispatch().await.status(),
        Status::Unauthorized
    );
    save(
        &client,
        &admin,
        "/api/stocks",
        json!({"stocks":[{"name":"다른 계좌","asset_class":"equity","symbol":"OTHER"}]}),
        "personal",
    )
    .await;
    save(
        &client,
        &member,
        "/api/accounts",
        json!({"accounts":[
            {"company":"KB증권","account_number":"111","account_type":"general"},
            {"company":"삼성증권","account_number":"222","account_type":"general"}
        ]}),
        "personal",
    )
    .await;
    save(
        &client,
        &member,
        "/api/allocation/sectors",
        json!({"upsert":[{"name":"광통신"}]}),
        "personal",
    )
    .await;
    save(&client, &member,"/api/stocks",json!({"stocks":[
        {"name":"미확인","asset_class":"equity","target_weight":7,"sector":"광통신","note":"보존"},
        {"name":"Coherent","symbol":"COHR","asset_class":"equity"},
        {"name":"원화 예수금","asset_class":"cash"}
    ]}), "personal").await;
    save(
        &client,
        &member,
        "/api/holdings",
        json!({"holdings":[
            {"stock_id":1,"account_id":1,"quantity":1,"market_value":3000},
            {"stock_id":1,"account_id":2,"quantity":2,"market_value":6000}
        ]}),
        "personal",
    )
    .await;
    let rows = list(&client, &member).await;
    assert_eq!(rows.len(), 3);
    assert_eq!(row(&rows, 1)["positions"][1]["quantity"], 2.);
    let split = json!({"expected_revision":row(&rows,1)["revision"],"account_id":2});
    let path = "/api/me/stocks/1/split";
    assert_eq!(
        post(&client, &admin, path, split.clone(), "combined")
            .await
            .0,
        Status::Conflict
    );
    let (code, body) = post(&client, &member, path, split.clone(), "combined").await;
    assert_eq!(code, Status::Ok, "{body}");
    assert_eq!(body["id"], 4);
    assert_eq!(
        post(&client, &member, path, split, "personal").await.0,
        Status::Conflict
    );
    let rows = list(&client, &member).await;
    assert_eq!(row(&rows, 1)["positions"][0]["account_number"], "111");
    assert_eq!(row(&rows, 1)["target_weight"], 7.);
    let separate = row(&rows, 4);
    assert_eq!(separate["positions"][0]["account_number"], "222");
    assert_eq!(separate["sector_allocations"][0]["sector"], "광통신");
    assert_eq!(separate["note"], "보존");
    assert!(separate["target_weight"].is_null());
    let link = |id| json!({"parent_id":2,"expected_parent_symbol":"COHR","expected_revision":row(&rows,id)["revision"],"expected_target_revision":row(&rows,2)["revision"]});
    assert_eq!(
        post(
            &client,
            &member,
            "/api/me/stocks/3/parent",
            link(3),
            "personal"
        )
        .await
        .0,
        Status::BadRequest
    );
    save(
        &client,
        &member,
        "/api/me/stocks/4/parent",
        link(4),
        "combined",
    )
    .await;
    let rows = list(&client, &member).await;
    assert_eq!(row(&rows, 4)["parent_id"], 2);
    assert!(row(&rows, 1)["parent_id"].is_null());
    assert_eq!(list(&client, &admin).await.len(), 1);
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    assert!(
        db.query_all_raw(auth::sql(db, "SELECT alias_name FROM stock_aliases", []))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn s01_link_compares_both_versions_and_copies_only_selected_strategy_fields() {
    let (client, _dir, owner) = test_client(false).await;
    check_link_choices(&client, &owner).await;
}

pub(super) async fn check_link_choices(client: &Client, owner: &Session) {
    save(
        client,
        owner,
        "/api/allocation/sectors",
        json!({"upsert":[{"name":"광통신"},{"name":"인프라"}]}),
        "personal",
    )
    .await;
    save(client,owner,"/api/stocks",json!({"stocks":[
        {"name":"코히어런트","asset_class":"equity","sector_allocations":[{"sector":"광통신","weight":70},{"sector":"인프라","weight":30}],"target_weight":7,"note":"엑셀"},
        {"name":"코히런트","asset_class":"equity","symbol":"COHR","sector":"인프라","target_weight":10,"note":"대표"}
    ]}),"personal").await;
    save(
        client,
        owner,
        "/api/holdings",
        json!({"holdings":[{"stock_id":1,"quantity":1,"market_value":5000}]}),
        "personal",
    )
    .await;
    let rows = list(client, owner).await;
    let link = |rows: &[Value]| {
        json!({"expected_revision":row(rows,1)["revision"],"parent_id":2,"expected_parent_symbol":"COHR",
        "expected_target_revision":row(rows,2)["revision"],"copy_sectors":true,"copy_target":true,"reason":"배분 검증"})
    };
    let url = "/api/me/stocks/1/parent";
    let mut wrong = link(&rows);
    wrong["reason"] = json!(" ");
    assert_eq!(
        post(client, owner, url, wrong, "personal").await.0,
        Status::BadRequest
    );
    save(
        client,
        owner,
        "/api/stocks",
        json!({"stocks":[{"id":2,"note":"확인 중"}]}),
        "personal",
    )
    .await;
    assert_eq!(
        post(client, owner, url, link(&rows), "personal").await.0,
        Status::Conflict
    );
    let fresh = list(client, owner).await;
    assert!(row(&fresh, 1)["parent_id"].is_null());
    assert_eq!(row(&fresh, 2)["target_weight"], 10.);
    save(client, owner, url, link(&fresh), "personal").await;
    let linked = list(client, owner).await;
    assert_eq!(row(&linked, 1)["parent_id"], 2);
    assert_eq!(row(&linked, 1)["positions"], row(&rows, 1)["positions"]);
    assert_eq!(
        row(&linked, 2)["sector_allocations"],
        row(&rows, 1)["sector_allocations"]
    );
    assert_eq!(row(&linked, 2)["note"], "확인 중");
    assert_eq!(row(&linked, 2)["target_weight"], 7.);
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let id = db
        .query_one_raw(auth::sql(
            db,
            "SELECT id FROM portfolios WHERE user_id=?",
            [session_info(client, owner).await["user"]["id"]
                .as_i64()
                .unwrap()
                .into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "id")
        .unwrap();
    let p = PortfolioDb::new(db.clone(), id);
    let history = crate::model::load_sector_changes(&p, Some(2), 10)
        .await
        .unwrap();
    assert_eq!(history.len(), 1);
    assert!(history[0].reason.contains("배분 검증"));
    let merged = crate::model::load_snapshot(&p).await.unwrap();
    assert_eq!(merged.holdings[0].stock_id, 2);
    save(client,owner,url,json!({"expected_revision":row(&linked,1)["revision"],"expected_parent_id":2,"parent_id":null}),"personal").await;
    let unlinked = list(client, owner).await;
    for key in [
        "sector_allocations",
        "note",
        "target_weight",
        "positions",
        "parent_id",
    ] {
        assert_eq!(row(&unlinked, 1)[key], row(&rows, 1)[key]);
    }
    assert_eq!(row(&unlinked, 2)["target_weight"], 7.);
    let restored = crate::model::load_snapshot(&p).await.unwrap();
    assert_eq!(restored.holdings[0].stock_id, 1);
    assert_eq!(restored.holdings[0].market_value, 5000.);
}

#[tokio::test]
async fn s07_recheck_is_private_and_atomic_for_both_existing_and_new_representatives() {
    let (client, _dir, _owner) = test_client(false).await;
    check_recheck(&client).await;
}

pub(super) async fn check_recheck(client: &Client) {
    let sys = login(client, "stock-admin", "stock-admin@example.com").await;
    let user = login(client, "recheck", "recheck@example.com").await;
    let other = login(client, "recheck-other", "recheck-other@example.com").await;
    save(
        client,
        &user,
        "/api/stocks",
        json!({"stocks":[
            {"name":"재검사 원본","asset_class":"equity","note":"원본 메모","target_weight":7},
            {"name":"재검사 연결","asset_class":"equity","target_weight":5},
            {"name":"재검사 대표","symbol":"RQX","asset_class":"equity","target_weight":4},
            {"name":"제외 현금","asset_class":"cash"},
            {"name":"제외 관심","asset_class":"equity"}
        ]}),
        "personal",
    )
    .await;
    save(
        client,
        &user,
        "/api/holdings",
        json!({"holdings":[
            {"stock_id":1,"quantity":1,"market_value":90},
            {"stock_id":2,"quantity":2,"market_value":80},
            {"stock_id":4,"market_value":70},
            {"stock_id":5,"quantity":0,"market_value":0}
        ]}),
        "personal",
    )
    .await;
    let db: &DatabaseConnection = client.rocket().state().unwrap();
    let txn = PortfolioDb::default_portfolio(db.clone())
        .begin()
        .await
        .unwrap();
    crate::stock_catalog::confirm_listing(&txn.conn, "RQY", "재검사 원본", None)
        .await
        .unwrap();
    let id = crate::stock_catalog::confirm_listing(&txn.conn, "RQX", "재검사 연결", None)
        .await
        .unwrap();
    txn.commit().await.unwrap();
    let path = "/api/me/stocks/recheck";
    let review = async |who: &Session| {
        client
            .get(path)
            .cookie(who.clone())
            .dispatch()
            .await
            .into_json::<Value>()
            .await
            .unwrap()
    };
    let first = review(&user).await;
    let candidates = first["rows"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(row(candidates, 1)["symbol"], "RQY");
    assert!(row(candidates, 1)["target_id"].is_null());
    assert_eq!(row(candidates, 2)["target_id"], 3);
    let selections = |rows: &[Value]| json!([{"id":1,"revision":row(rows,1)["revision"]},{"id":2,"revision":row(rows,2)["revision"]}]);
    let expected =
        json!({"stock_master_id":id,"broker":"","alias_name":"재검사 연결","symbol":"RQX"});
    let status = client
        .delete("/api/admin/stock-aliases")
        .cookie(sys.clone())
        .header(ContentType::JSON)
        .body(json!({"expected":expected}).to_string())
        .dispatch()
        .await
        .status();
    assert_eq!(status, Status::NoContent);
    assert_eq!(
        post(client, &user, path, selections(candidates), "combined")
            .await
            .0,
        Status::Conflict
    );
    assert!(row(&list(client, &user).await, 1)["symbol"].is_null());
    assert_eq!(
        post(
            client,
            &sys,
            "/api/admin/stock-aliases/create",
            expected,
            "personal"
        )
        .await
        .0,
        Status::NoContent
    );
    let fresh = review(&user).await;
    let choices = selections(fresh["rows"].as_array().unwrap());
    assert_eq!(
        post(client, &other, path, choices.clone(), "personal")
            .await
            .0,
        Status::Conflict
    );
    save(client, &user, path, choices, "personal").await;
    let rows = list(client, &user).await;
    assert_eq!(row(&rows, 1)["symbol"], "RQY");
    assert_eq!(row(&rows, 1)["note"], "원본 메모");
    assert_eq!(row(&rows, 1)["target_weight"], 7.);
    assert_eq!(row(&rows, 2)["parent_id"], 3);
    assert_eq!(row(&rows, 3)["target_weight"], 4.);
    assert_eq!(review(&user).await["history"].as_array().unwrap().len(), 2);
    assert!(
        review(&other).await["history"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    save(client,&user,"/api/me/stocks/2/parent",json!({"expected_revision":row(&rows,2)["revision"],"expected_parent_id":3,"parent_id":null}),"personal").await;
    let blocked = review(&user).await;
    assert!(blocked["rows"][0]["symbol"].is_null());
    assert!(
        blocked["rows"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("해제")
    );
    assert_eq!(blocked["history"][0]["action"], "연결 해제");
}
