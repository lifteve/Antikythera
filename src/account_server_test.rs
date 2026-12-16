use super::*;
use crate::account_protocol::{Account, Registration, RegistrationStatus, Session};
use ed25519_dalek::{Signer, SigningKey};
use reqwest::{Client, Response};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use tokio::task::JoinHandle;

struct Fixture {
    addr: String,
    client: Client,
    task: JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fixture {
    async fn start(db: &Path) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = format!("http://{}", listener.local_addr()?);
        let router = router(app(AccountStore::open(db)?));
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Ok(Self {
            addr,
            client: Client::builder().timeout(Duration::from_secs(3)).build()?,
            task,
        })
    }
    async fn nonce(
        &self,
        purpose: Purpose,
        signing_key: &str,
        new_key: Option<&str>,
    ) -> Result<String> {
        let req = ChallengeRequest {
            purpose,
            signing_key: signing_key.to_owned(),
            new_signing_key: new_key.map(str::to_owned),
        };
        Ok(self
            .client
            .post(format!("{}/v2/auth/challenges", self.addr))
            .json(&req)
            .send()
            .await?
            .error_for_status()?
            .json::<Challenge>()
            .await?
            .nonce)
    }
    async fn proof(&self, purpose: Purpose, signer: &SigningKey) -> Result<Proof> {
        let signing_key = public(signer);
        let nonce = self.nonce(purpose, &signing_key, None).await?;
        sign(signer, purpose, nonce)
    }
    async fn post<T: serde::Serialize>(
        &self,
        path: &str,
        body: &T,
        bearer: Option<&str>,
    ) -> Result<Response> {
        let mut req = self.client.post(format!("{}{path}", self.addr)).json(body);
        if let Some(token) = bearer {
            req = req.bearer_auth(token);
        }
        Ok(req.send().await?)
    }
    async fn me(&self, token: &str) -> Result<Response> {
        Ok(self
            .client
            .get(format!("{}/v2/me", self.addr))
            .bearer_auth(token)
            .send()
            .await?)
    }
}
fn public(key: &SigningKey) -> String {
    hex::encode(key.verifying_key().to_bytes())
}
fn sign(key: &SigningKey, purpose: Purpose, nonce: String) -> Result<Proof> {
    let signing_key = public(key);
    let signature = hex::encode(
        key.sign(&transcript(
            purpose,
            &signing_key,
            &nonce,
            None,
            ProofRole::Current,
        )?)
        .to_bytes(),
    );
    Ok(Proof {
        signing_key,
        nonce,
        signature,
    })
}
async fn signed_login(f: &Fixture, signer: &SigningKey) -> Result<Response> {
    f.post(
        "/v2/sessions",
        &f.proof(Purpose::Login, signer).await?,
        None,
    )
    .await
}
async fn status_code(response: Response, code: StatusCode, error: &str) -> Result<()> {
    assert_eq!(response.status(), code);
    if !error.is_empty() {
        assert_eq!(response.json::<serde_json::Value>().await?["error"], error);
    }
    Ok(())
}
async fn rotation(f: &Fixture, old: &SigningKey, new: &SigningKey) -> Result<Rotation> {
    let signing_key = public(old);
    let new_signing_key = public(new);
    let nonce = f
        .nonce(Purpose::Rotate, &signing_key, Some(&new_signing_key))
        .await?;
    let msg = |role| {
        transcript(
            Purpose::Rotate,
            &signing_key,
            &nonce,
            Some(&new_signing_key),
            role,
        )
    };
    let signature = hex::encode(old.sign(&msg(ProofRole::Current)?).to_bytes());
    let new_signature = hex::encode(new.sign(&msg(ProofRole::New)?).to_bytes());
    Ok(Rotation {
        signing_key,
        new_signing_key,
        nonce,
        signature,
        new_signature,
    })
}

#[tokio::test]
async fn approval_duplicate_scope_replay_and_rotation_over_loopback() -> Result<()> {
    const REG: &str = "/v2/registrations";
    const STAT: &str = "/v2/registrations/status";
    const ROT: &str = "/v2/account/keys/rotate";
    let temp = tempdir()?;
    let path = temp.path().join("accounts.sqlite");
    assert!(approve(&path, &"11".repeat(32)).is_err());
    assert!(!path.exists());
    let old = SigningKey::from_bytes(&[1; 32]);
    let new = SigningKey::from_bytes(&[2; 32]);
    let other = SigningKey::from_bytes(&[3; 32]);
    let f = Fixture::start(&path).await?;

    for p in [
        "/v1/challenge",
        "/v1/session",
        "/v1/messages",
        "/v1/contacts",
        "/v2/admin/approve",
    ] {
        status_code(
            f.post(p, &serde_json::json!({}), None).await?,
            StatusCode::NOT_FOUND,
            "",
        )
        .await?;
    }
    status_code(
        signed_login(&f, &old).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    status_code(
        f.post(
            STAT,
            &f.proof(Purpose::RegistrationStatus, &old).await?,
            None,
        )
        .await?,
        StatusCode::NOT_FOUND,
        "registration_not_found",
    )
    .await?;

    let first = f.proof(Purpose::Register, &old).await?;
    let wrong_purpose = sign(&old, Purpose::Login, first.nonce.clone())?;
    status_code(
        f.post("/v2/sessions", &wrong_purpose, None).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    let registered: Registration = f
        .post(REG, &first, None)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(registered.status, RegistrationStatus::Pending);
    status_code(
        f.post(REG, &first, None).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    let duplicate: Registration = f
        .post(REG, &f.proof(Purpose::Register, &old).await?, None)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(duplicate.registration_id, registered.registration_id);
    assert_eq!(duplicate.status, RegistrationStatus::Pending);
    status_code(
        signed_login(&f, &old).await?,
        StatusCode::FORBIDDEN,
        "registration_pending",
    )
    .await?;
    status_code(
        f.me(&registered.registration_id).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;

    let other_r: Registration = f
        .post(REG, &f.proof(Purpose::Register, &other).await?, None)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_ne!(other_r.registration_id, registered.registration_id);
    assert!(approve(&path, &"22".repeat(32)).is_err());
    let approved = approve(&path, &registered.registration_id)?;
    assert_eq!(
        approve(&path, &registered.registration_id)?.user_id,
        approved.user_id
    );
    let current: Registration = f
        .post(
            STAT,
            &f.proof(Purpose::RegistrationStatus, &old).await?,
            None,
        )
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(current.registration_id, registered.registration_id);
    assert_eq!(current.status, RegistrationStatus::Approved);
    status_code(
        signed_login(&f, &other).await?,
        StatusCode::FORBIDDEN,
        "registration_pending",
    )
    .await?;

    let res = signed_login(&f, &old).await?.error_for_status()?;
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let first_session: Session = res.json().await?;
    let second_session: Session = signed_login(&f, &old)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(first_session.user_id, approved.user_id);
    assert_ne!(first_session.token, second_session.token);
    let expected_hash = Sha256::digest(hex::decode(&first_session.token)?).to_vec();
    let db = rusqlite::Connection::open(&path)?;
    let hashed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM v2_sessions WHERE token_hash=?1)",
        [&expected_hash],
        |r| r.get(0),
    )?;
    assert!(hashed);
    drop(db);

    let before_restart = f.proof(Purpose::Login, &old).await?;
    drop(f);
    let f = Fixture::start(&path).await?;
    status_code(
        f.post("/v2/sessions", &before_restart, None).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    let me: Account = f
        .me(&first_session.token)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(me.user_id, approved.user_id);

    let mut rotate = rotation(&f, &old, &new).await?;
    let correct = rotate.new_signature.clone();
    rotate.new_signature = rotate.signature.clone(); // wrong role and signer
    status_code(
        f.post(ROT, &rotate, Some(&first_session.token)).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    rotate.new_signature = correct;
    status_code(
        f.post(ROT, &rotate, None).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    let to_existing = rotation(&f, &old, &other).await?;
    status_code(
        f.post(ROT, &to_existing, Some(&first_session.token))
            .await?,
        StatusCode::CONFLICT,
        "signing_key_unavailable",
    )
    .await?;
    let rotated: Account = f
        .post(ROT, &rotate, Some(&first_session.token))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(rotated.user_id, approved.user_id);
    assert_eq!(rotated.signing_key, public(&new));
    for revoked in [&first_session.token, &second_session.token] {
        status_code(
            f.me(revoked).await?,
            StatusCode::UNAUTHORIZED,
            "authentication_failed",
        )
        .await?;
    }
    status_code(
        signed_login(&f, &old).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    status_code(
        f.post(REG, &f.proof(Purpose::Register, &old).await?, None)
            .await?,
        StatusCode::CONFLICT,
        "signing_key_unavailable",
    )
    .await?;
    status_code(
        f.post(
            STAT,
            &f.proof(Purpose::RegistrationStatus, &old).await?,
            None,
        )
        .await?,
        StatusCode::NOT_FOUND,
        "registration_not_found",
    )
    .await?;
    let replaced: Session = signed_login(&f, &new)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(replaced.user_id, approved.user_id);
    let back = rotation(&f, &new, &old).await?;
    status_code(
        f.post(ROT, &back, Some(&replaced.token)).await?,
        StatusCode::CONFLICT,
        "signing_key_unavailable",
    )
    .await?;
    status_code(
        f.post(ROT, &rotate, Some(&replaced.token)).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    drop(f);
    let f = Fixture::start(&path).await?;
    status_code(
        f.me(&first_session.token).await?,
        StatusCode::UNAUTHORIZED,
        "authentication_failed",
    )
    .await?;
    assert_eq!(
        f.me(&replaced.token)
            .await?
            .error_for_status()?
            .json::<Account>()
            .await?
            .signing_key,
        public(&new)
    );
    assert_eq!(
        approve(&path, &registered.registration_id)?.user_id,
        approved.user_id
    );
    Ok(())
}
