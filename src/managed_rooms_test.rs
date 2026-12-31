use super::*;
use crate::attachment::{Editor, Epoch};
use antikythera::{account_protocol as ap, account_server::approve};
use anyhow::Result;
use ed25519_dalek::{Signer, SigningKey};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;

struct Fixture {
    base: String,
    client: reqwest::Client,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Fixture {
    async fn start(path: &Path) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let router = room_router(path, true, false)?;
        let task = tokio::spawn(async {
            axum::serve(listener, router).await.unwrap();
        });
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self { base, client, task })
    }
    async fn get(&self, path: &str, token: &str) -> Result<reqwest::Response> {
        Ok(self
            .client
            .get(format!("{}{path}", self.base))
            .bearer_auth(token)
            .send()
            .await?)
    }
    async fn post<T: serde::Serialize>(
        &self,
        path: &str,
        token: Option<&str>,
        payload: &T,
    ) -> Result<reqwest::Response> {
        let mut req = self
            .client
            .post(format!("{}{path}", self.base))
            .json(payload);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        Ok(req.send().await?)
    }
    async fn account_nonce(
        &self,
        purpose: ap::Purpose,
        signing_key: &str,
        new_signing_key: Option<String>,
    ) -> Result<String> {
        Ok(self
            .post(
                "/v2/auth/challenges",
                None,
                &ap::ChallengeRequest {
                    purpose,
                    signing_key: signing_key.to_owned(),
                    new_signing_key,
                },
            )
            .await?
            .error_for_status()?
            .json::<ap::Challenge>()
            .await?
            .nonce)
    }
    async fn account_proof(&self, purpose: ap::Purpose, key: &SigningKey) -> Result<ap::Proof> {
        let signing_key = public(key);
        let nonce = self.account_nonce(purpose, &signing_key, None).await?;
        let msg = ap::transcript(purpose, &signing_key, &nonce, None, ap::ProofRole::Current)?;
        Ok(ap::Proof {
            signing_key,
            nonce,
            signature: hex::encode(key.sign(&msg).to_bytes()),
        })
    }
    async fn login(&self, key: &SigningKey) -> Result<reqwest::Response> {
        self.post(
            "/v2/sessions",
            None,
            &self.account_proof(ap::Purpose::Login, key).await?,
        )
        .await
    }
    async fn approve_and_login(&self, path: &Path, key: &SigningKey) -> Result<ap::Session> {
        let r: ap::Registration = self
            .post(
                "/v2/registrations",
                None,
                &self.account_proof(ap::Purpose::Register, key).await?,
            )
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(r.status, ap::RegistrationStatus::Pending);
        assert_eq!(self.login(key).await?.status(), StatusCode::FORBIDDEN);
        let approved = approve(path, &r.registration_id)?;
        let session: ap::Session = self.login(key).await?.error_for_status()?.json().await?;
        assert_eq!(session.user_id, approved.user_id);
        Ok(session)
    }
    async fn room_proof(&self, profile: &Profile, account_user_id: Option<&str>) -> Result<Auth> {
        let nonce = self
            .post("/v1/challenge", None, &serde_json::json!({}))
            .await?
            .error_for_status()?
            .json::<Nonce>()
            .await?
            .nonce;
        let room = profile.room()?;
        let member = profile.member()?;
        let sig = if let Some(user_id) = account_user_id {
            profile.sign(&room_grant_transcript(&room, &member.id, &nonce, user_id)?)?
        } else {
            profile.sign_auth(&nonce)?
        };
        Ok(Auth {
            room,
            member,
            nonce,
            sig,
        })
    }
    async fn room_session(&self, profile: &Profile, account: &ap::Session) -> Result<Session> {
        Ok(self
            .post(
                "/v1/session",
                Some(&account.token),
                &self.room_proof(profile, Some(&account.user_id)).await?,
            )
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
    async fn rotate_account(
        &self,
        old: &SigningKey,
        new: &SigningKey,
        token: &str,
    ) -> Result<ap::Account> {
        let key = public(old);
        let next = public(new);
        let nonce = self
            .account_nonce(ap::Purpose::Rotate, &key, Some(next.clone()))
            .await?;
        let sign = |signer: &SigningKey, role| -> Result<String> {
            Ok(hex::encode(
                signer
                    .sign(&ap::transcript(
                        ap::Purpose::Rotate,
                        &key,
                        &nonce,
                        Some(&next),
                        role,
                    )?)
                    .to_bytes(),
            ))
        };
        let signature = sign(old, ap::ProofRole::Current)?;
        let new_signature = sign(new, ap::ProofRole::New)?;
        Ok(self
            .post(
                "/v2/account/keys/rotate",
                Some(token),
                &ap::Rotation {
                    signing_key: key,
                    new_signing_key: next,
                    nonce,
                    signature,
                    new_signature,
                },
            )
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
}
fn public(k: &SigningKey) -> String {
    hex::encode(k.verifying_key().to_bytes())
}

#[tokio::test]
async fn approved_accounts_and_room_memberships_compose_over_http() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("managed.sqlite");
    let f = Fixture::start(&path).await?;
    assert!(listener_db::claim(&path, ListenerMode::LegacyRooms).is_err());
    assert!(listener_db::claim(&path, ListenerMode::AccountOnly).is_err());
    assert_eq!(
        f.post("/v1/contacts", None, &serde_json::json!({}))
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    let old = SigningKey::from_bytes(&[7; 32]);
    let new = SigningKey::from_bytes(&[8; 32]);
    let owner_account = f
        .approve_and_login(&path, &SigningKey::from_bytes(&[6; 32]))
        .await?;
    let bob_account = f.approve_and_login(&path, &old).await?;
    let outsider = f
        .approve_and_login(&path, &SigningKey::from_bytes(&[9; 32]))
        .await?;

    let witness = new_invite();
    let owner = Profile::new(witness.clone(), "Owner".into())?;
    let bob = Profile::new(witness.clone(), "Bob".into())?;
    let other_room = new_invite();
    let owner_proof = f.room_proof(&owner, Some(&owner_account.user_id)).await?;
    assert_eq!(
        f.post("/v1/session", None, &owner_proof).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.post("/v1/session", Some(&outsider.token), &owner_proof)
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_wire = f.room_proof(&owner, None).await?;
    assert_eq!(
        f.post("/v1/session", Some(&owner_account.token), &old_wire)
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let owner_room: Session = f
        .post("/v1/session", Some(&owner_account.token), &owner_proof)
        .await?
        .error_for_status()?
        .json()
        .await?;
    let bob_room = f.room_session(&bob, &bob_account).await?;
    assert_eq!(
        f.get("/v2/me", &bob_account.token).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let repeat = f.room_proof(&bob, Some(&bob_account.user_id)).await?;
    assert_eq!(
        f.post("/v1/session", Some(&bob_account.token), &repeat)
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(bob_room.remaining_ms, Some(120_000));
    let mut previous = 120_000;
    for _ in 0..70 {
        let relogin: ap::Session = f.login(&old).await?.error_for_status()?.json().await?;
        let next = f.room_session(&bob, &relogin).await?;
        let remaining = next.remaining_ms.unwrap();
        assert!(remaining <= previous && remaining < 120_000);
        previous = remaining;
        assert_eq!(next.token, bob_room.token); // successful exchange preserves existing live grants
    }
    {
        let sql = Connection::open(&path)?;
        let count: i64 = sql.query_row(
            "SELECT count(*) FROM v2_sessions WHERE user_id=?1",
            [&bob_account.user_id],
            |r| r.get(0),
        )?;
        assert_eq!(
            count, 0,
            "successful room exchanges must not leave login sessions"
        );
    }
    let wrong_auth = f.room_proof(&bob, Some(&outsider.user_id)).await?;
    assert_eq!(
        f.post("/v1/session", Some(&outsider.token), &wrong_auth)
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let new_login: ap::Session = f.login(&old).await?.error_for_status()?.json().await?;
    let substitute = Profile::new(witness, "Second Bob".into())?;
    let conflicting = f
        .room_proof(&substitute, Some(&bob_account.user_id))
        .await?;
    assert_eq!(
        f.post("/v1/session", Some(&new_login.token), &conflicting)
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.get("/v2/me", &bob_room.token).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.get("/v1/roster", &bob_account.token).await?.status(),
        StatusCode::UNAUTHORIZED
    );

    assert_eq!(
        f.get("/v2/me", &new_login.token).await?.status(),
        StatusCode::OK
    );
    let roster = vec![owner.member()?, bob.member()?];
    // Sample each HTTP route once. tests/room_access.rs explores role/epoch combinations.
    for path in [
        "/v1/events",
        "/v1/roster",
        &format!("/v1/attachments/{}", "33".repeat(32)),
        "/v1/epochs/editor",
    ] {
        assert_eq!(
            f.get(path, &bob_room.token).await?.status(),
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    // Even the editor cannot send data before activating the first epoch.
    let attempted = Message::encrypt(&owner, &roster, b"must not write")?;
    assert_eq!(
        f.post("/v1/messages", Some(&owner_room.token), &attempted)
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let editor: Editor = f
        .get("/v1/epochs/editor", &owner_room.token)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(editor.active, 0);
    assert_eq!(
        editor.account_user_ids.get(&bob.id()?),
        Some(&bob_account.user_id)
    );
    assert_eq!(
        editor.account_user_ids.get(&owner.id()?),
        Some(&owner_account.user_id)
    );
    let epoch = Epoch::make(&owner, 1, &editor.candidates)?;
    f.post("/v1/epochs/editor", Some(&owner_room.token), &epoch)
        .await?
        .error_for_status()?;

    let alternate = Profile::new(other_room, "other".into())?;
    assert_eq!(
        f.get(
            &format!("/v1/rooms/{}/events", alternate.room()?),
            &bob_room.token
        )
        .await?
        .status(),
        StatusCode::FORBIDDEN
    );
    let feed_path = format!("/v1/rooms/{}/events", bob.room()?);
    let feed = f
        .get(&feed_path, &bob_room.token)
        .await?
        .error_for_status()?;
    let mut events = feed.bytes_stream().eventsource();
    let text = GroupText::encrypt(&owner, &epoch, b"approved")?;
    f.post("/v1/messages", Some(&owner_room.token), &text)
        .await?
        .error_for_status()?;
    let event = events.next().await.expect("message event")?;
    assert_eq!(event.event, "group-message");
    let row: GroupEntry = serde_json::from_str(&event.data)?;
    assert_eq!(row.group.decrypt(&bob, &epoch, &row.sender)?, "approved");

    let rotation_session: ap::Session = f.login(&old).await?.error_for_status()?.json().await?;
    let changed = f
        .rotate_account(&old, &new, &rotation_session.token)
        .await?;
    assert_eq!(changed.user_id, bob_account.user_id);
    assert_eq!(
        f.get("/v1/roster", &bob_room.token).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        f.get(&feed_path, &bob_room.token).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let text = GroupText::encrypt(&owner, &epoch, b"after rotation")?;
    f.post("/v1/messages", Some(&owner_room.token), &text)
        .await?
        .error_for_status()?;
    let error = events.next().await.expect("revocation event")?;
    assert_eq!(error.event, "error");
    assert_eq!(error.data, "authentication failed");
    assert!(events.next().await.is_none());
    assert_eq!(f.login(&old).await?.status(), StatusCode::UNAUTHORIZED);

    let replacement: ap::Session = f.login(&new).await?.error_for_status()?.json().await?;
    assert_eq!(replacement.user_id, bob_account.user_id);
    drop(f);
    let f = Fixture::start(&path).await?;
    let bob_again = f.room_session(&bob, &replacement).await?;
    let members: Vec<Member> = f
        .get("/v1/roster", &bob_again.token)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(members.len(), 2);
    let feed = f
        .get(&feed_path, &bob_again.token)
        .await?
        .error_for_status()?;
    let mut events = feed.bytes_stream().eventsource();
    let event = events.next().await.expect("replayed message")?;
    let row: GroupEntry = serde_json::from_str(&event.data)?;
    assert_eq!(row.group.decrypt(&bob, &epoch, &row.sender)?, "approved");
    let wrong = f.room_proof(&bob, Some(&outsider.user_id)).await?;
    assert_eq!(
        f.post("/v1/session", Some(&outsider.token), &wrong)
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );

    // Drain the second pre-existing message before observing the shutdown event.
    let second = events.next().await.expect("second replay")?;
    assert_eq!(second.event, "group-message");

    // Deletion requires the owner profile, live grant and the expected epoch.
    use crate::room_admin::DeleteRoom;
    let login: ap::Session = f
        .login(&SigningKey::from_bytes(&[6; 32]))
        .await?
        .error_for_status()?
        .json()
        .await?;
    let grant = f.room_session(&owner, &login).await?;
    let endpoint = "/v1/rooms/delete";
    let delete = |p: &Profile, n, token: &str| DeleteRoom::new(p, n, token);
    for (p, n, token, status) in [
        (&bob, 1, &bob_again.token, StatusCode::FORBIDDEN),
        (&bob, 1, &grant.token, StatusCode::UNAUTHORIZED),
        (&owner, 0, &grant.token, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            f.post(endpoint, Some(token), &delete(p, n, token)?)
                .await?
                .status(),
            status
        );
    }
    f.post(
        endpoint,
        Some(&grant.token),
        &delete(&owner, 1, &grant.token)?,
    )
    .await?
    .error_for_status()?;
    assert_eq!(
        f.get("/v1/roster", &bob_again.token).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(events.next().await.unwrap()?.event, "error");
    drop(f);
    let f = Fixture::start(&path).await?;
    let login: ap::Session = f.login(&new).await?.error_for_status()?.json().await?;
    let proof = f.room_proof(&bob, Some(&login.user_id)).await?;
    assert_eq!(
        f.post("/v1/session", Some(&login.token), &proof)
            .await?
            .status(),
        StatusCode::GONE
    );
    let db = Connection::open(&path)?;
    for table in [
        "members",
        "managed_room_accounts",
        "room_epochs",
        "messages",
        "attachments",
    ] {
        let count: i64 = db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE room=?1"),
            [owner.room()?],
            |r| r.get(0),
        )?;
        assert_eq!(count, 0);
    }
    Ok(())
}
