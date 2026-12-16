use super::{
    AccountInfo, Local, RelayOps, Seed, Storage,
    relay::{Authenticated, Http, canonical_hex},
};
use crate::account_protocol::{Account, Registration, RegistrationStatus};
use anyhow::{Context, Result, ensure};

pub(super) struct Machine<S, T> {
    pub storage: S,
    pub relay: T,
}
impl<S: Storage, T: RelayOps> Machine<S, T> {
    fn load(&self) -> Result<Local> {
        self.storage
            .load()?
            .context("account slot has no keys; run account register")
    }

    fn registration_record(&self, local: &mut Local, reply: &Registration) -> Result<()> {
        ensure!(
            canonical_hex(&reply.registration_id, 32),
            "invalid registration ID from relay"
        );
        if let Some(id) = &local.registration_id {
            ensure!(
                *id == reply.registration_id,
                "relay returned a different registration"
            );
        } else {
            local.registration_id = Some(reply.registration_id.clone());
            self.storage.save(local)?;
        }
        Ok(())
    }

    pub async fn register(&self) -> Result<Registration> {
        let _guard = self.storage.lock()?;
        let mut local = match self.storage.load()? {
            Some(keys) => keys,
            None => {
                let keys = Local::new();
                // If registration reaches the relay before this process receives
                // a response, this same key identifies the original registration.
                self.storage.save(&keys)?;
                keys
            }
        };
        if let Some(r) = ready_registration(&local) {
            return Ok(r);
        }
        let response = self.relay.register(&local.auth).await?;
        self.registration_record(&mut local, &response)?;
        Ok(response)
    }

    pub async fn registration_status(&self) -> Result<Registration> {
        let _guard = self.storage.lock()?;
        let mut local = self.load()?;
        if let Some(r) = ready_registration(&local) {
            return Ok(r);
        }
        let response = self.relay.registration_status(&local.auth).await?;
        self.registration_record(&mut local, &response)?;
        Ok(response)
    }

    pub async fn login(&self) -> Result<AccountInfo> {
        let _guard = self.storage.lock()?;
        let (local, live) = self.authenticate_locked().await?;
        Ok(public_info(live.account, &local))
    }

    // Callers hold the account operation lock until they stop using the
    // verified session (including across the managed room handshake).
    async fn authenticate_locked(&self) -> Result<(Local, Authenticated)> {
        let mut local = self.load()?;
        if local.pending_auth.is_some() {
            return self.reconcile_rotation(local, None).await;
        }
        // A direct login must not accidentally activate locally generated but
        // never-registered keys after an interrupted enrollment.
        if local.user_id.is_none() {
            let status = self.relay.registration_status(&local.auth).await?;
            self.registration_record(&mut local, &status)?;
            ensure!(
                status.status == RegistrationStatus::Approved,
                "account registration is awaiting approval"
            );
        }
        let live = self
            .relay
            .authenticate(&local.auth)
            .await?
            .context("account authentication was rejected")?;
        check_identity(&live.account, &local.auth, local.user_id.as_deref())?;
        if local.user_id.is_none() {
            local.user_id = Some(live.account.user_id.clone());
            self.storage.save(&local)?;
        }
        Ok((local, live))
    }

    pub async fn rotate(&self) -> Result<AccountInfo> {
        let _guard = self.storage.lock()?;
        let mut local = self.load()?;
        if local.pending_auth.is_some() {
            let (local, live) = self.reconcile_rotation(local, None).await?;
            return Ok(public_info(live.account, &local));
        }
        // Rotation requires an already established server identity and current
        // authentication with the old key; no recovery using a seed alone.
        let expected = local
            .user_id
            .as_deref()
            .context("run account login before rotating")?;
        let current = self
            .relay
            .authenticate(&local.auth)
            .await?
            .context("current authentication key is not valid; rotation cannot start")?;
        check_identity(&current.account, &local.auth, Some(expected))?;
        local.pending_auth = Some(Seed::fresh());
        // Persist both keys before interacting with the relay. Finalization
        // replaces only the authentication seed, not the conversation seed.
        self.storage.save(&local)?;
        let (local, live) = self.reconcile_rotation(local, Some(current)).await?;
        Ok(public_info(live.account, &local))
    }

    async fn reconcile_rotation(
        &self,
        local: Local,
        known_current: Option<Authenticated>,
    ) -> Result<(Local, Authenticated)> {
        let expected = local
            .user_id
            .as_deref()
            .context("rotation has no recorded user ID")?;
        let next = local
            .pending_auth
            .as_ref()
            .context("rotation has no staged key")?;

        if let Some(live) = self.relay.authenticate(next).await? {
            check_identity(&live.account, next, Some(expected))?;
            return self.finish_rotation(local, live);
        }
        let current = match known_current {
            Some(auth) => auth,
            None => self.relay.authenticate(&local.auth).await?.context(
                "neither saved key was accepted; rotation remains pending with both keys saved",
            )?,
        };
        check_identity(&current.account, &local.auth, Some(expected))?;
        let acknowledgement = self.relay.rotate(&local.auth, &current, next).await;
        if let Ok(ack) = &acknowledgement {
            check_identity(ack, next, Some(expected))?;
        }
        // A failed/timeout request may actually have committed. Always try to
        // verify exactly the same staged key and original user before judging
        // whether local state can be finalized.
        match self.relay.authenticate(next).await {
            Ok(Some(live)) => {
                check_identity(&live.account, next, Some(expected))?;
                self.finish_rotation(local, live)
            }
            Ok(None) => {
                acknowledgement.context("rotation remains pending with both keys saved")?;
                anyhow::bail!(
                    "the relay did not confirm the replacement key; both keys remain saved"
                )
            }
            Err(error) => {
                Err(error).context("rotation could not be verified; both keys remain saved")
            }
        }
    }

    fn finish_rotation(
        &self,
        mut local: Local,
        live: Authenticated,
    ) -> Result<(Local, Authenticated)> {
        local.auth = local
            .pending_auth
            .take()
            .context("no staged authentication key")?;
        self.storage.save(&local)?;
        Ok((local, live))
    }
}

impl<S: Storage> Machine<S, Http> {
    pub async fn issue_room_session<P: serde::Serialize>(
        &self,
        prove: impl FnOnce(&str, String) -> Result<P>,
    ) -> Result<super::RoomSession> {
        // A listening process may wake as rotation invalidates its room
        // grant while the rotating process still holds the Keychain lock.
        let wait = std::time::Duration::from_millis(250);
        let until = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let _guard = loop {
            match self.storage.lock() {
                Ok(guard) => break guard,
                Err(error)
                    if error.is::<super::storage::Busy>()
                        && tokio::time::Instant::now() < until =>
                {
                    tokio::time::sleep(wait).await;
                }
                Err(error) => return Err(error),
            }
        };
        let (_, live) = self.authenticate_locked().await?;
        self.relay.issue_room_session(&live, prove).await
    }
}

fn ready_registration(local: &Local) -> Option<Registration> {
    local.user_id.as_ref()?;
    Some(Registration {
        registration_id: local.registration_id.clone()?,
        status: RegistrationStatus::Approved,
    })
}

fn check_identity(account: &Account, key: &Seed, original: Option<&str>) -> Result<()> {
    ensure!(
        canonical_hex(&account.user_id, 32),
        "invalid account ID from relay"
    );
    ensure!(
        key.signing_public() == account.signing_key,
        "relay authenticated a different signing key"
    );
    ensure!(
        original.is_none_or(|expected| expected == account.user_id),
        "relay authenticated a different user; local keys were not changed"
    );
    Ok(())
}

fn public_info(account: Account, local: &Local) -> AccountInfo {
    AccountInfo {
        user_id: account.user_id,
        signing_key: account.signing_key,
        conversation_public_key: local.conversation.conversation_public(),
    }
}

#[cfg(test)]
#[path = "machine_test.rs"]
mod tests;
