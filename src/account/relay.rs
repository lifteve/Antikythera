use super::local::Seed;
use crate::account_protocol::{
    Account, Challenge, ChallengeRequest, Proof, ProofRole, Purpose, Registration, Rotation,
    Session, transcript,
};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, Response, StatusCode, Url, redirect::Policy};
use std::time::Duration;
use zeroize::Zeroizing;

pub(super) struct Authenticated {
    pub account: Account,
    pub(super) token: Zeroizing<String>,
}

pub(super) trait RelayOps {
    async fn register(&self, auth: &Seed) -> Result<Registration>;
    async fn registration_status(&self, auth: &Seed) -> Result<Registration>;
    async fn authenticate(&self, auth: &Seed) -> Result<Option<Authenticated>>;
    async fn rotate(&self, auth: &Seed, current: &Authenticated, next: &Seed) -> Result<Account>;
}

pub(super) struct Http {
    base: Url,
    client: Client,
}

impl Http {
    pub fn new(endpoint: &str) -> Result<Self> {
        let base = Url::parse(endpoint).context("invalid account relay URL")?;
        ensure!(
            base.scheme() == "https"
                || (base.scheme() == "http"
                    && matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
            "use HTTPS except on a loopback development relay"
        );
        ensure!(
            base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none()
                && base.path() == "/",
            "account relay must be an origin without credentials, path, query, or fragment"
        );
        Ok(Self {
            base,
            client: Client::builder()
                .no_proxy()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(12))
                .build()?,
        })
    }

    pub fn origin(&self) -> &str {
        self.base.as_str()
    }

    fn url(&self, path: &str) -> Result<Url> {
        self.base.join(path).context("invalid account API route")
    }

    async fn challenge(&self, purpose: Purpose, key: &str, next: Option<&str>) -> Result<String> {
        let response = self
            .client
            .post(self.url("/v2/auth/challenges")?)
            .json(&ChallengeRequest {
                purpose,
                signing_key: key.into(),
                new_signing_key: next.map(str::to_owned),
            })
            .send()
            .await?;
        let nonce = parse::<Challenge>(response, "get authentication challenge")
            .await?
            .nonce;
        ensure!(
            canonical_hex(&nonce, 32),
            "invalid account challenge from relay"
        );
        Ok(nonce)
    }

    async fn proof(&self, purpose: Purpose, auth: &Seed) -> Result<Proof> {
        let signing_key = auth.signing_public();
        let nonce = self.challenge(purpose, &signing_key, None).await?;
        let signed = transcript(purpose, &signing_key, &nonce, None, ProofRole::Current)?;
        Ok(Proof {
            signing_key,
            nonce,
            signature: auth.sign(&signed),
        })
    }

    pub async fn issue_room_session<P: serde::Serialize>(
        &self,
        current: &Authenticated,
        prove: impl FnOnce(&str, String) -> Result<P>,
    ) -> Result<super::RoomSession> {
        let challenge: Challenge = parse(
            self.client.post(self.url("/v1/challenge")?).send().await?,
            "get room challenge",
        )
        .await?;
        ensure!(
            canonical_hex(&challenge.nonce, 32),
            "invalid room challenge from relay"
        );
        let signed_room_proof = prove(&current.account.user_id, challenge.nonce)?;
        let room: super::RoomSession = parse(
            self.client
                .post(self.url("/v1/session")?)
                .bearer_auth(current.token.as_str())
                .json(&signed_room_proof)
                .send()
                .await?,
            "start managed room session",
        )
        .await?;
        ensure!(
            canonical_hex(&room.token, 32),
            "invalid room session from relay"
        );
        ensure!(
            room.token != current.token.as_str(),
            "relay returned an account bearer in place of the room session"
        );
        Ok(room)
    }

    async fn enrollment(&self, auth: &Seed, purpose: Purpose, path: &str) -> Result<Registration> {
        let proof = self.proof(purpose, auth).await?;
        parse(
            self.client
                .post(self.url(path)?)
                .json(&proof)
                .send()
                .await?,
            "registration",
        )
        .await
    }
}

pub(super) fn canonical_hex(s: &str, bytes: usize) -> bool {
    s.len() == bytes * 2
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

async fn parse<T: serde::de::DeserializeOwned>(response: Response, action: &str) -> Result<T> {
    let status = response.status();
    ensure!(
        status.is_success(),
        "account relay could not {action}: HTTP {status}"
    );
    response
        .json()
        .await
        .context("invalid account relay response")
}

impl RelayOps for Http {
    async fn register(&self, auth: &Seed) -> Result<Registration> {
        self.enrollment(auth, Purpose::Register, "/v2/registrations")
            .await
    }

    async fn registration_status(&self, auth: &Seed) -> Result<Registration> {
        self.enrollment(
            auth,
            Purpose::RegistrationStatus,
            "/v2/registrations/status",
        )
        .await
    }

    async fn authenticate(&self, auth: &Seed) -> Result<Option<Authenticated>> {
        let proof = self.proof(Purpose::Login, auth).await?;
        let response = self
            .client
            .post(self.url("/v2/sessions")?)
            .json(&proof)
            .send()
            .await?;
        match response.status() {
            StatusCode::UNAUTHORIZED => return Ok(None),
            StatusCode::FORBIDDEN => anyhow::bail!("account registration is awaiting approval"),
            _ => (),
        }
        let session = parse::<Session>(response, "start authenticated session").await?;
        let token = Zeroizing::new(session.token);
        let response = self
            .client
            .get(self.url("/v2/me")?)
            .bearer_auth(token.as_str())
            .send()
            .await?;
        let account = parse::<Account>(response, "verify session identity").await?;
        ensure!(
            session.user_id == account.user_id,
            "relay returned inconsistent user identities"
        );
        ensure!(
            proof.signing_key == account.signing_key,
            "session signing key mismatch"
        );
        ensure!(
            canonical_hex(&account.user_id, 32),
            "invalid account ID from relay"
        );
        Ok(Some(Authenticated { account, token }))
    }

    async fn rotate(&self, auth: &Seed, current: &Authenticated, next: &Seed) -> Result<Account> {
        let signing_key = auth.signing_public();
        let new_signing_key = next.signing_public();
        let nonce = self
            .challenge(Purpose::Rotate, &signing_key, Some(&new_signing_key))
            .await?;
        let proof = |key: &Seed, role| -> Result<String> {
            Ok(key.sign(&transcript(
                Purpose::Rotate,
                &signing_key,
                &nonce,
                Some(&new_signing_key),
                role,
            )?))
        };
        let body = Rotation {
            signature: proof(auth, ProofRole::Current)?,
            new_signature: proof(next, ProofRole::New)?,
            nonce,
            signing_key,
            new_signing_key,
        };
        let response = self
            .client
            .post(self.url("/v2/account/keys/rotate")?)
            .bearer_auth(current.token.as_str())
            .json(&body)
            .send()
            .await?;
        parse(response, "rotate authentication key").await
    }
}
