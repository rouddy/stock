//! 서버는 필드별 데이터 키를 공개키로 봉인한다. 개인키는 워커에만 있다.
use crate::{auth::sql, integrations::Fields, kb::Kb, web::AppConfig};
use anyhow::{Context, Result, anyhow, ensure};
use aws_lc_rs::{
    encoding::{AsDer, PublicKeyX509Der},
    rsa::{
        OAEP_SHA256_MGF1SHA256, OaepPrivateDecryptingKey, OaepPublicEncryptingKey,
        PrivateDecryptingKey, PublicEncryptingKey,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    aead,
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use zeroize::Zeroizing;

pub fn enabled() -> bool {
    std::env::var_os("STOCK_PUBLIC_KEY_FILE").is_some()
}

pub fn secret(field: &str) -> bool {
    matches!(field, "app_key" | "app_secret" | "api_key" | "client_id" | "client_secret")
}

pub struct PublicKey {
    key: OaepPublicEncryptingKey,
    id: String,
}

impl PublicKey {
    pub fn load() -> Result<Self> {
        let path = std::env::var_os("STOCK_PUBLIC_KEY_FILE").context("연동 공개키가 없습니다")?;
        Self::parse(&std::fs::read(path).context("연동 공개키를 읽을 수 없습니다")?)
    }

    fn parse(der: &[u8]) -> Result<Self> {
        let key = PublicEncryptingKey::from_der(der)
            .ok()
            .context("잘못된 연동 공개키")?;
        ensure!(
            key.key_size_bits() == 3072,
            "RSA 3072비트 공개키가 필요합니다"
        );
        Ok(Self {
            key: OaepPublicEncryptingKey::new(key)
                .ok()
                .context("RSA 초기화 실패")?,
            id: STANDARD.encode(digest(&SHA256, der)),
        })
    }

    pub fn seal(&self, portfolio: i64, provider: &str, field: &str, value: &str) -> Result<String> {
        let fail = || anyhow!("연동 자격증명 암호화 실패");
        let rng = SystemRandom::new();
        let mut dek = [0; 32];
        let mut nonce = [0; 12];
        rng.fill(&mut dek).map_err(|_| fail())?;
        rng.fill(&mut nonce).map_err(|_| fail())?;
        let mut wrapped = vec![0; self.key.ciphertext_size()];
        self.key
            .encrypt(&OAEP_SHA256_MGF1SHA256, &dek, &mut wrapped, None)
            .map_err(|_| fail())?;
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &dek).map_err(|_| fail())?;
        let mut data = value.as_bytes().to_vec();
        let aad = format!("stock:v1:{}:{portfolio}:{provider}:{field}", self.id);
        aead::LessSafeKey::new(key)
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(aad.as_bytes()),
                &mut data,
            )
            .map_err(|_| fail())?;
        Ok(format!(
            "v1.{}.{}.{}.{}",
            self.id,
            STANDARD.encode(wrapped),
            STANDARD.encode(nonce),
            STANDARD.encode(data)
        ))
    }
}

pub(crate) struct PrivateKey {
    key: OaepPrivateDecryptingKey,
    id: String,
}

impl PrivateKey {
    pub fn load() -> Result<Self> {
        let private_path =
            std::env::var_os("WORKER_PRIVATE_KEY_FILE").context("연동 개인키가 없습니다")?;
        let public_path =
            std::env::var_os("STOCK_PUBLIC_KEY_FILE").context("연동 공개키가 없습니다")?;
        let pem = Zeroizing::new(
            std::fs::read_to_string(private_path).context("연동 개인키를 읽을 수 없습니다")?,
        );
        let public = std::fs::read(public_path).context("연동 공개키를 읽을 수 없습니다")?;
        Self::parse(&pem, &public)
    }

    fn parse(pem: &str, public: &[u8]) -> Result<Self> {
        let pem = pem.trim();
        let encoded = pem
            .strip_prefix("-----BEGIN PRIVATE KEY-----")
            .and_then(|pem| pem.strip_suffix("-----END PRIVATE KEY-----"))
            .context("잘못된 연동 개인키 형식")?;
        let encoded = Zeroizing::new(encoded.split_ascii_whitespace().collect::<String>());
        let der = Zeroizing::new(
            STANDARD
                .decode(encoded.as_bytes())
                .context("잘못된 연동 개인키 형식")?,
        );
        let key = PrivateDecryptingKey::from_pkcs8(&der)
            .ok()
            .context("잘못된 연동 개인키")?;
        let public_der = AsDer::<PublicKeyX509Der>::as_der(&key.public_key())
            .ok()
            .context("연동 공개키를 확인할 수 없습니다")?;
        ensure!(
            key.key_size_bits() == 3072 && public_der.as_ref() == public,
            "연동 키 쌍이 일치하지 않습니다"
        );
        Ok(Self {
            key: OaepPrivateDecryptingKey::new(key)
                .ok()
                .context("RSA 초기화 실패")?,
            id: STANDARD.encode(digest(&SHA256, public)),
        })
    }

    pub fn open(&self, portfolio: i64, provider: &str, field: &str, value: &str) -> Result<String> {
        let fail = || anyhow!("연동 자격증명 복호화 실패");
        let parts: Vec<_> = value.splitn(6, '.').collect();
        let ["v1", id, wrapped, nonce, data] = parts.as_slice() else {
            return Err(fail());
        };
        ensure!(*id == self.id, fail());
        let wrapped = STANDARD.decode(wrapped).map_err(|_| fail())?;
        let nonce = STANDARD.decode(nonce).map_err(|_| fail())?;
        let mut data = Zeroizing::new(STANDARD.decode(data).map_err(|_| fail())?);
        ensure!(
            wrapped.len() == self.key.key_size_bytes() && (17..=528).contains(&data.len()),
            fail()
        );
        let nonce = aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| fail())?;
        let mut dek = Zeroizing::new(vec![0; self.key.min_output_size()]);
        let dek = self
            .key
            .decrypt(&OAEP_SHA256_MGF1SHA256, &wrapped, &mut dek, None)
            .map_err(|_| fail())?;
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, dek).map_err(|_| fail())?;
        let aad = format!("stock:v1:{id}:{portfolio}:{provider}:{field}");
        let clear = aead::LessSafeKey::new(key)
            .open_in_place(nonce, aead::Aad::from(aad.as_bytes()), &mut data)
            .map_err(|_| fail())?;
        Ok(std::str::from_utf8(clear).map_err(|_| fail())?.to_owned())
    }
}

pub fn protect(id: i64, provider: &str, field: &str, value: String) -> Result<String> {
    if enabled() && secret(field) {
        PublicKey::load()?.seal(id, provider, field, &value)
    } else {
        Ok(value)
    }
}

const MAGIC: &[u8] = b"STOCK-RSA1\0";

impl Kb {
    pub fn pack(&self, id: i64, provider: &str, fields: &Fields) -> Result<Vec<u8>> {
        if !enabled() {
            return self.seal(fields, provider);
        }
        // 계좌번호, 사용자 ID 등 원장 매칭에 필요한 메타데이터도 저장 시 보호한다.
        let data = self.seal(fields, &format!("metadata:{id}:{provider}"))?;
        Ok([MAGIC, &data].concat())
    }

    pub fn unpack(&self, id: i64, provider: &str, bytes: &[u8]) -> Result<Fields> {
        if !enabled() {
            ensure!(!bytes.starts_with(MAGIC), "공개키 설정이 필요합니다");
            return self.unseal(bytes, provider);
        }
        let data = bytes
            .strip_prefix(MAGIC)
            .context("기존 연동 정보 이관이 필요합니다")?;
        self.unseal(data, &format!("metadata:{id}:{provider}"))
    }
}

pub async fn migrate(db: &DatabaseConnection, config: &AppConfig) -> Result<()> {
    if !enabled() {
        ensure!(
            std::env::var_os("STOCK_BROKER_WORKER_URL").is_none(),
            "워커 사용 시 연동 공개키가 필요합니다"
        );
        let query = "SELECT 1 FROM portfolio_kb_connection WHERE substr(sealed,1,11)=?
            UNION ALL SELECT 1 FROM integration_connections
            WHERE provider IN ('kb','koreaexim','hana','kis','kiwoom_rest','toss','ls') AND substr(sealed,1,11)=? LIMIT 1";
        ensure!(
            db.query_one_raw(sql(
                db,
                query,
                [MAGIC.to_vec().into(), MAGIC.to_vec().into()]
            ))
            .await?
            .is_none(),
            "공개키로 이관된 연동 정보가 있습니다. 공개키와 워커 설정을 복원하세요"
        );
        return Ok(());
    }
    ensure!(
        std::env::var_os("STOCK_BROKER_WORKER_URL").is_some(),
        "연동 워커 주소가 없습니다"
    );
    let public = PublicKey::load()?;
    let txn = db.begin().await?;
    let portfolios =
        "SELECT p.id,u.portfolio_key FROM portfolios p LEFT JOIN users u ON u.id=p.user_id
        WHERE EXISTS (SELECT 1 FROM portfolio_kb_connection k WHERE k.portfolio_id=p.id)
        OR EXISTS (SELECT 1 FROM integration_connections c WHERE c.portfolio_id=p.id
                   AND c.provider IN ('kb','koreaexim','hana','kis','kiwoom_rest','toss','ls'))";
    let rows = txn.query_all_raw(sql(db, portfolios, [])).await?;
    for row in rows {
        let id: i64 = row.try_get_by_index(0)?;
        let target = &config.database_path;
        let dir = &config.mysql_key_dir;
        let path = if id == 0 {
            target.key_anchor(dir)
        } else {
            target.member_key_anchor(dir, &row.try_get_by_index::<String>(1)?)
        };
        let legacy = Kb::legacy(&path);
        let current = Kb::new(&path);
        let mut binding = None;
        // KB 키를 먼저 이관해 계좌에 저장된 연결 해시도 같은 트랜잭션에서 교체한다.
        let query = "SELECT '' AS provider,sealed FROM portfolio_kb_connection WHERE portfolio_id=?
            UNION ALL SELECT provider,sealed FROM integration_connections
            WHERE portfolio_id=? AND provider IN ('kb','koreaexim','hana','kis','kiwoom_rest','toss','ls') ORDER BY provider";
        let records = txn
            .query_all_raw(sql(db, query, [id.into(), id.into()]))
            .await?;
        for record in records {
            let provider: String = record.try_get_by_index(0)?;
            let old: Vec<u8> = record.try_get_by_index(1)?;
            if old.starts_with(MAGIC) {
                let fields = current.unpack(id, &provider, &old)?;
                for (key, value) in fields {
                    if secret(&key) {
                        ensure!(
                            value.starts_with(&format!("v1.{}.", public.id)),
                            "기존 연동 공개키와 일치하지 않습니다"
                        );
                    }
                }
                continue;
            }
            let mut fields: Fields = legacy.unseal(&old, &provider)?;
            if provider == "kb"
                && let Some((before, after)) = &binding
                && fields.get("_binding") == Some(before)
            {
                fields.insert("_binding".into(), String::clone(after));
            }
            for (key, value) in &mut fields {
                if secret(key) {
                    *value = public.seal(id, &provider, key, value)?;
                }
            }
            let new = current.pack(id, &provider, &fields)?;
            let update = if provider.is_empty() {
                binding = Some((Kb::binding(&old), Kb::binding(&new)));
                sql(
                    db,
                    "UPDATE portfolio_kb_connection SET sealed=? WHERE portfolio_id=? AND sealed=?",
                    [new.into(), id.into(), old.into()],
                )
            } else {
                sql(
                    db,
                    "UPDATE integration_connections SET sealed=? WHERE portfolio_id=? AND provider=? AND sealed=?",
                    [new.into(), id.into(), provider.into(), old.into()],
                )
            };
            ensure!(
                txn.execute_raw(update).await?.rows_affected() == 1,
                "이관 중 연동 정보가 변경되었습니다"
            );
        }
    }
    txn.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der, PublicKeyX509Der},
        rsa::{KeySize, PrivateDecryptingKey},
    };
    use serde_json::json;
    use std::{fs, process::Command};

    // 환경 변수를 다른 병렬 테스트와 공유하지 않도록 별도 프로세스에서 실행한다.
    #[tokio::test]
    async fn migration_and_worker_roundtrip() -> Result<()> {
        if std::env::var_os("STOCK_MIGRATION_TEST").is_none() {
            let dir = tempfile::tempdir()?;
            let private = PrivateDecryptingKey::generate(KeySize::Rsa3072).unwrap();
            let public = AsDer::<PublicKeyX509Der>::as_der(&private.public_key()).unwrap();
            let path = dir.path().join("public.der");
            fs::write(&path, public.as_ref())?;
            let private = AsDer::<Pkcs8V1Der>::as_der(&private).unwrap();
            fs::write(
                dir.path().join("private.pem"),
                format!(
                    "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                    STANDARD.encode(private.as_ref())
                ),
            )?;
            let status = Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "envelope::tests::migration_and_worker_roundtrip",
                    "--nocapture",
                ])
                .env("STOCK_MIGRATION_TEST", dir.path())
                .env("STOCK_PUBLIC_KEY_FILE", path)
                .env("WORKER_PRIVATE_KEY_FILE", dir.path().join("private.pem"))
                .env("STOCK_BROKER_WORKER_URL", "https://localhost")
                .status()?;
            assert!(status.success());
            return Ok(());
        }
        let root = std::path::PathBuf::from(std::env::var_os("STOCK_MIGRATION_TEST").unwrap());
        let (_, mut config) = crate::load_config(Some(root.join("portfolio.db")))?;
        if let Ok(url) = std::env::var("STOCK_TEST_ENVELOPE_MYSQL_URL") {
            config.database_path = crate::db::DatabaseTarget::try_from(url)?;
            assert!(matches!(
                config.database_path,
                crate::db::DatabaseTarget::Mysql(_)
            ));
            config.mysql_key_dir = root.clone();
        }
        let path = config.database_path.key_anchor(&config.mysql_key_dir);
        let db = config.database_path.connect().await?;
        let legacy = Kb::legacy(&path);
        let kb = legacy.seal(&json!({"app_key":"fixture","app_secret":"test-secret"}), "")?;
        let account = legacy.seal(
            &json!({"account_number":"12345678","_binding":Kb::binding(&kb)}),
            "kb",
        )?;
        db.execute_raw(sql(&db,"INSERT INTO portfolio_kb_connection(portfolio_id,sealed,verified_at) VALUES (0,?,'now')",[kb.clone().into()])).await?;
        db.execute_raw(sql(
            &db,
            "INSERT INTO integration_connections(portfolio_id,provider,sealed) VALUES (0,'kb',?)",
            [vec![1u8].into()],
        ))
        .await?;
        assert!(migrate(&db, &config).await.is_err());
        let read = |table: &str| {
            sql(
                &db,
                &format!("SELECT sealed FROM {table} WHERE portfolio_id=0"),
                [],
            )
        };
        assert_eq!(
            db.query_one_raw(read("portfolio_kb_connection"))
                .await?
                .unwrap()
                .try_get_by_index::<Vec<u8>>(0)?,
            kb
        );
        db.execute_raw(sql(
            &db,
            "UPDATE integration_connections SET sealed=? WHERE portfolio_id=0",
            [account.into()],
        ))
        .await?;
        migrate(&db, &config).await?;
        fs::remove_file(format!("{}.kb-key", path.display()))?;
        migrate(&db, &config).await?;
        let current = Kb::new(&path);
        let kb: Vec<u8> = db
            .query_one_raw(read("portfolio_kb_connection"))
            .await?
            .unwrap()
            .try_get_by_index(0)?;
        let account: Vec<u8> = db
            .query_one_raw(read("integration_connections"))
            .await?
            .unwrap()
            .try_get_by_index(0)?;
        assert_eq!(
            current.unpack(0, "kb", &account)?["_binding"],
            Kb::binding(&kb)
        );
        assert!(current.unpack(1, "", &kb).is_err());
        let fields = current.unpack(0, "", &kb)?;
        assert!(!fields["app_secret"].contains("test-secret"));
        let store = crate::family::Store::new(
            crate::portfolio_db::PortfolioDb::default_portfolio(db.clone()),
            &path,
        );
        for patch in [json!({"api_key":"fx-secret"}), json!({})] {
            let input = serde_json::from_value(json!({"sync_holdings":false,"fields":patch}))?;
            crate::integrations::save_connection(&store, "hana", input).await?;
        }
        let status = crate::integrations::status(&store).await?;
        assert_eq!(
            status["connections"]["hana"]["saved_secrets"],
            json!(["api_key"])
        );
        assert!(!status.to_string().contains("fx-secret"));
        let stored:Vec<u8>=db.query_one_raw(sql(&db,"SELECT sealed FROM integration_connections WHERE portfolio_id=0 AND provider='hana'",[])).await?.unwrap().try_get_by_index(0)?;
        let fx = current.unpack(0, "hana", &stored)?;
        assert!(fx["api_key"].starts_with("v1."));
        let key = PrivateKey::load()?;
        assert_eq!(
            key.open(0, "", "app_secret", &fields["app_secret"])?,
            "test-secret"
        );
        assert_eq!(key.open(0, "hana", "api_key", &fx["api_key"])?, "fx-secret");
        assert!(
            key.open(1, "", "app_secret", &fields["app_secret"])
                .is_err()
        );
        assert!(key.open(0, "", "app_key", &fields["app_secret"]).is_err());
        assert!(key.open(0, "koreaexim", "api_key", &fx["api_key"]).is_err());
        Ok(())
    }
}
