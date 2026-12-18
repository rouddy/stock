//! 같은 API 자격증명의 접근 토큰을 만료 전까지 재사용한다.
use anyhow::{Context, Result};
use ring::digest::{SHA256, digest};
use std::{collections::HashMap, future::Future, time::Instant};
use tokio::sync::Mutex;

use super::Fields;

pub(super) struct AccessToken {
    pub value: String,
    pub expires: Instant,
}

#[derive(Default)]
pub(super) struct TokenCache(Mutex<HashMap<[u8; 32], AccessToken>>);

impl TokenCache {
    pub async fn get(
        &self,
        keys: &Fields,
        rejected: Option<&str>,
        issue: impl Future<Output = Result<AccessToken>>,
    ) -> Result<String> {
        let binding = digest(&SHA256, &serde_json::to_vec(keys)?);
        let binding: [u8; 32] = binding.as_ref().try_into().expect("SHA-256 출력 길이");
        let mut tokens = self.0.lock().await;
        tokens.retain(|_, token| token.expires > Instant::now());
        if let Some(token) = tokens.get(&binding)
            && rejected != Some(token.value.as_str())
        {
            return Ok(token.value.clone());
        }
        tokens.remove(&binding);
        let token = issue.await?;
        let value = token.value.clone();
        tokens.insert(binding, token);
        Ok(value)
    }
}

pub(super) fn api_keys(fields: &Fields, broker: &str) -> Result<Fields> {
    select_fields(
        fields,
        &["app_key", "app_secret"],
        &format!("{broker} App Key와 App Secret을 등록하세요"),
    )
}

pub(super) fn select_fields(fields: &Fields, names: &[&str], missing: &str) -> Result<Fields> {
    names
        .iter()
        .map(|&name| {
            let value = fields
                .get(name)
                .cloned()
                .with_context(|| missing.to_owned())?;
            Ok((name.to_owned(), value))
        })
        .collect()
}
