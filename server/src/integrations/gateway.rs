//! 워커 Pod 안에서만 접근 가능한 API 호출기. DB와 개인키를 마운트하지 않는다.
use super::{Fields, market};
use crate::kb::Kb;
use anyhow::{Result, bail, ensure};
use rocket::{State, http::Status, serde::json::Json};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};
use tokio::sync::Mutex;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    provider: String,
    operation: String,
    fields: Fields,
    input: Value,
    binding: String,
}

struct Gateway {
    kb: Kb,
    quotes: Mutex<Option<(String, market::Session)>>,
}

impl Gateway {
    async fn run(&self, job: Lookup) -> Result<Value> {
        let Lookup {
            provider,
            operation,
            fields,
            input,
            binding,
        } = job;
        match (provider.as_str(), operation.as_str()) {
            ("", "kb" | "verify") => {
                let inquiry = if operation == "kb" {
                    Some(serde_json::from_value(input)?)
                } else {
                    None
                };
                self.kb.lookup(&fields, binding.as_bytes(), inquiry).await
            }
            ("koreaexim" | "hana", "fx") => Ok(json!(market::rates(&provider, &fields).await?)),
            ("korsec" | "kiwoom", "verify" | "quote") => {
                ensure!(
                    fields.contains_key("app_key") && fields.contains_key("app_secret"),
                    "인증 정보 누락"
                );
                let mut cache = self.quotes.lock().await;
                if operation == "verify"
                    || !matches!(&*cache,Some((id,s)) if id==&binding && s.expires>Instant::now())
                {
                    *cache = Some((
                        binding,
                        market::issue_quote_session(&provider, &fields).await?,
                    ));
                }
                if operation == "verify" {
                    return Ok(Value::Null);
                }
                let symbol = serde_json::from_value::<String>(input)?;
                let session = &cache.as_ref().unwrap().1;
                Ok(json!(
                    market::worker_price(&provider, &fields, session, &symbol).await?
                ))
            }
            _ => bail!("지원하지 않는 조회입니다"),
        }
    }
}

#[rocket::post("/", format = "json", data = "<job>")]
async fn lookup(gateway: &State<Gateway>, job: Json<Lookup>) -> Result<Json<Value>, Status> {
    gateway
        .run(job.into_inner())
        .await
        .map(Json)
        .map_err(|_| Status::BadGateway)
}

pub async fn serve() -> Result<()> {
    let config = rocket::Config::figment()
        .merge(("address", "127.0.0.1"))
        .merge(("port", 8123))
        .merge(("log_level", "off"));
    rocket::custom(config)
        .manage(Gateway {
            kb: Kb::new(Path::new("/unused")),
            quotes: Mutex::default(),
        })
        .mount("/", rocket::routes![lookup])
        .launch()
        .await
        .map_err(|_| anyhow::anyhow!("연동 조회기 실행 실패"))?;
    Ok(())
}
