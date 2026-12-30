//! 저장한 개인 설정을 기준으로 대화에서 이어갈 단계를 계산한다.
use crate::{model, portfolio_db::PortfolioDb};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(super) async fn status(db: &PortfolioDb, args: Value) -> Result<Value> {
    ensure!(
        args == json!({}),
        "투자 전략 설정 진행 상황 조회에는 인자를 지정할 수 없습니다"
    );
    // 웹에서 동시에 설정을 수정해도 메모와 섹터를 같은 시점에 읽는다.
    let txn = db.begin().await?;
    let has_philosophy = !model::load_settings(&txn).await?.notes.trim().is_empty();
    let sectors = model::load_sectors(&txn).await?;
    txn.commit().await?;

    let missing: Vec<_> = sectors
        .iter()
        .filter(|s| s.benchmark_etfs.is_empty())
        .map(|s| &s.name)
        .collect();
    let has_sectors = !sectors.is_empty();
    let benchmarks = if missing.len() == sectors.len() {
        "pending"
    } else if missing.is_empty() {
        "completed"
    } else {
        "partial"
    };
    let (current_step, next_action, guidance) = if !has_philosophy {
        (
            1,
            "define_philosophy",
            "먼저 투자 목적을 묻고 기간·감수할 손실·제외 기준을 한 번에 하나씩 확인하세요. 투자 원칙 초안을 보여 주고 승인 후에만 update_settings의 notes로 저장하세요.",
        )
    } else if !has_sectors {
        (
            2,
            "design_sectors",
            "get_strategy의 투자 원칙에서 출발해 관심 산업과 포함·제외 기준을 함께 정하세요. 섹터 초안은 비교 ETF와 함께 검토하고 일괄 저장할 수 있습니다.",
        )
    } else if !missing.is_empty() {
        (
            3,
            "setup_benchmarks",
            "get_strategy로 기존 설정을 확인하고 미설정 섹터의 후보를 list_etf_benchmarks로 찾으세요. 비교 근거와 출처·기준일을 한 표로 제시하고 나중에 수정할 수 있음을 알린 뒤 승인한 변경만 upsert_sectors 한 번으로 저장하세요.",
        )
    } else {
        (
            4,
            "investment_report",
            "get_strategy와 get_portfolio_summary를 바탕으로 투자 원칙과의 일치 여부, 집중 위험, 추가 투자 검토 순서를 보고하세요. 잔고나 목표가 부족하면 금액을 추정하지 말고 필요한 자료와 점검 계획을 제시하세요.",
        )
    };
    // 보고서는 클라이언트가 대화에 작성하므로 발행 이력을 가정하지 않는다.
    Ok(json!({
        "scope": "personal",
        "current_step": current_step,
        "total_steps": 4,
        "steps": {
            "investment_philosophy": if has_philosophy { "completed" } else { "pending" },
            "sectors": if has_sectors { "completed" } else { "pending" },
            "benchmark_etfs": benchmarks,
            "investment_report": if current_step == 4 { "ready" } else { "pending" }
        },
        "sector_count": sectors.len(),
        "missing_benchmark_sectors": missing,
        "next_action": next_action,
        "guidance": guidance,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{Transport, get_strategy, tools_call, update_settings, upsert_sectors};

    async fn read(db: &PortfolioDb) -> Value {
        let params = json!({"name":"get_onboarding_status"});
        let result = tools_call(db, None, &params, Transport::Stdio { family_read: false })
            .await
            .unwrap();
        assert_eq!(result["isError"], false, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn progress_follows_saved_changes_including_partial_and_cleared_benchmarks() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let db = crate::db::connect(&dir.path().join("onboarding.db")).await?;
        let empty = read(&db).await;
        assert_eq!(empty["current_step"], 1);
        assert_eq!(empty["total_steps"], 4);
        assert_eq!(empty["next_action"], "define_philosophy");
        assert_eq!(
            empty["steps"],
            json!({
                "investment_philosophy":"pending", "sectors":"pending",
                "benchmark_etfs":"pending", "investment_report":"pending"
            })
        );
        assert_eq!(empty["missing_benchmark_sectors"], json!([]));
        update_settings(&db, json!({"notes":" \n\t　"})).await?;
        assert_eq!(read(&db).await, empty);

        update_settings(&db, json!({"notes":"# 개인 투자 원칙"})).await?;
        let next = read(&db).await;
        assert_eq!(next["current_step"], 2);
        assert_eq!(next["next_action"], "design_sectors");
        assert_eq!(next["steps"]["investment_philosophy"], "completed");
        assert!(!next.to_string().contains("# 개인 투자 원칙"));

        upsert_sectors(
            &db,
            json!({"sectors":[
                {"name":"전력망","sort_order":2,"description":"개인 분류 기준"},
                {"name":"반도체","sort_order":1}
            ]}),
        )
        .await?;
        let sectors = read(&db).await;
        assert_eq!(sectors["current_step"], 3);
        assert_eq!(sectors["steps"]["sectors"], "completed");
        assert_eq!(sectors["steps"]["benchmark_etfs"], "pending");
        assert_eq!(
            sectors["missing_benchmark_sectors"],
            json!(["반도체", "전력망"])
        );
        upsert_sectors(
            &db,
            json!({"sectors":[{"name":"반도체","benchmark_etfs":["SOXX"]}]}),
        )
        .await?;
        let partial = read(&db).await;
        assert_eq!(partial["sector_count"], 2);
        assert_eq!(partial["next_action"], "setup_benchmarks");
        assert_eq!(partial["steps"]["benchmark_etfs"], "partial");
        assert_eq!(partial["missing_benchmark_sectors"], json!(["전력망"]));
        assert!(!partial.to_string().contains("개인 분류 기준"));

        upsert_sectors(
            &db,
            json!({"sectors":[{"name":"전력망","benchmark_etfs":["GRID"]}]}),
        )
        .await?;
        let before = get_strategy(&db).await?;
        let ready = read(&db).await;
        assert_eq!(ready["current_step"], 4);
        assert_eq!(ready["next_action"], "investment_report");
        assert_eq!(ready["steps"]["benchmark_etfs"], "completed");
        assert_eq!(ready["steps"]["investment_report"], "ready");
        assert_eq!(ready["missing_benchmark_sectors"], json!([]));
        assert_eq!(get_strategy(&db).await?, before);

        upsert_sectors(
            &db,
            json!({"sectors":[{"name":"전력망","benchmark_etfs":[]}]}),
        )
        .await?;
        assert_eq!(read(&db).await, partial);
        update_settings(&db, json!({"notes":""})).await?;
        let reset = read(&db).await;
        assert_eq!(reset["current_step"], 1);
        assert_eq!(reset["steps"]["benchmark_etfs"], "partial");
        Ok(())
    }

    #[tokio::test]
    async fn status_is_read_only_and_cannot_select_another_portfolio() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = crate::db::connect(&dir.path().join("status.db")).await?;
        for transport in [
            Transport::Stdio { family_read: false },
            Transport::Http {
                oauth: false,
                family_read: false,
            },
            Transport::Http {
                oauth: true,
                family_read: true,
            },
        ] {
            let tools = crate::mcp::tool_definitions(transport);
            let tool = tools
                .iter()
                .find(|t| t["name"] == "get_onboarding_status")
                .unwrap();
            assert_eq!(
                tool["annotations"],
                json!({"readOnlyHint":true,"openWorldHint":false})
            );
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            for args in [
                json!({"portfolio_id":0}),
                json!({"scope":"family"}),
                json!([]),
            ] {
                let params = json!({"name":"get_onboarding_status","arguments":args});
                let result = tools_call(&db, None, &params, transport).await.unwrap();
                assert_eq!(result["isError"], true);
            }
        }
        Ok(())
    }
}
