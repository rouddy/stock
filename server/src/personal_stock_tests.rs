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
