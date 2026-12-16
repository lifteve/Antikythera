use super::*;
use crate::attachment::{
    self as a, ChunkSpec, Editor, Epoch, Plan, Publication, Publish, Resume, Started, UploadUrl,
};
use crate::objects::Transfer;
use reqwest::{Method, StatusCode};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File};

async fn editor(relay: &Relay, s: &Session) -> Result<Editor> {
    let state: Editor = decode(
        relay
            .http
            .get(relay.endpoint("/v1/epochs/editor")?)
            .bearer_auth(&s.token)
            .timeout(Duration::from_secs(15))
            .send()
            .await?,
    )
    .await?;
    if relay.managed() {
        ensure!(
            state.account_user_ids.len() == state.candidates.len(),
            "managed room candidate account bindings are incomplete"
        );
        for member in &state.candidates {
            let user_id = state
                .account_user_ids
                .get(&member.id)
                .context("candidate has no account binding")?;
            let _id: [u8; 32] = bytes(user_id)?;
        }
    }
    Ok(state)
}
pub(super) async fn candidates(relay: &Relay, profile: &Profile) -> Result<()> {
    let s = relay.session(profile).await?;
    let state = editor(relay, &s).await?;
    let room = profile.room()?;
    for m in &state.candidates {
        m.verify(&room)?;
    }
    let candidates = state
        .candidates
        .iter()
        .map(|m| {
            let mut fields = serde_json::json!({"id":m.id,"name":m.label});
            if let Some(user_id) = state.account_user_ids.get(&m.id) {
                fields["account_user_id"] = serde_json::json!(user_id);
            }
            fields
        })
        .collect::<Vec<_>>();
    print_json(&serde_json::json!({"active":state.active,"candidates":candidates}))
}
pub(super) async fn rotate(relay: &Relay, profile: &Profile, member: Vec<String>) -> Result<()> {
    let session = relay.session(profile).await?;
    let state = editor(relay, &session).await?;
    let mut allowed: BTreeSet<String> = member.into_iter().collect();
    allowed.insert(profile.id()?);
    let roster: Vec<_> = state
        .candidates
        .into_iter()
        .filter(|m| allowed.contains(&m.id))
        .collect();
    ensure!(
        roster.len() == allowed.len(),
        "unknown candidate fingerprint"
    );
    let next = state.active.checked_add(1).context("epoch overflow")?;
    let epoch = Epoch::make(profile, next, &roster)?;
    let observed: Epoch = decode(
        relay
            .http
            .post(relay.endpoint("/v1/epochs/editor")?)
            .bearer_auth(&session.token)
            .json(&epoch)
            .timeout(Duration::from_secs(15))
            .send()
            .await?,
    )
    .await?;
    ensure!(
        observed.signature == epoch.signature,
        "epoch confirmation mismatch"
    );
    print_json(&serde_json::json!({"epoch":next,"members":allowed}))
}
fn load_state(path: &Path) -> Result<Resume> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_file() && meta.permissions().mode() & 0o077 == 0,
            "resume state must be a regular private file (mode 0600)"
        );
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn source(file: &Path) -> Result<File> {
    let f = File::open(file)?;
    ensure!(f.metadata()?.is_file(), "source must be a regular file");
    Ok(f)
}
pub(super) async fn attach(
    relay: &Relay,
    profile: &Profile,
    file: &Path,
    state_path: &Path,
) -> Result<()> {
    let f = source(file)?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .context("source needs a UTF-8 filename")?
        .to_string();
    let size = f.metadata()?.len();
    let (manifest, digests) = a::fingerprint(f, size, name)?;
    let sender = profile.id()?;
    let state = if fs::symlink_metadata(state_path).is_ok() {
        let state = load_state(state_path)?;
        ensure!(
            state.manifest == manifest
                && state.source_digests == digests
                && state.profile_id == sender
                && state.relay == relay.base.as_str(),
            "resume denied: source, profile or relay changed; use a new state file"
        );
        state
    } else {
        let plan = Plan {
            id: fresh(),
            count: manifest.count,
            ciphertext_size: size + manifest.count as u64 * 16,
        };
        let state = Resume {
            plan,
            manifest,
            source_digests: digests,
            key: fresh(),
            profile_id: sender,
            relay: relay.base.to_string(),
        };
        state.plan.validate()?;
        state.manifest.verify(&state.plan)?;
        write_secret(state_path, &serde_json::to_vec(&state)?)?;
        state
    };
    state.plan.validate()?;
    state.manifest.verify(&state.plan)?;
    let plan = &state.plan;
    let key = bytes(&state.key)?;
    let room = profile.room()?;
    let session = relay.session(profile).await?;
    let started: Started = decode(
        relay
            .http
            .post(relay.endpoint("/v1/attachments")?)
            .bearer_auth(&session.token)
            .json(plan)
            .timeout(Duration::from_secs(15))
            .send()
            .await?,
    )
    .await?;
    if let Some(cursor) = started.cursor {
        return print_json(
            &serde_json::json!({"attachment_id":plan.id,"cursor":cursor,"already_published":true}),
        );
    }
    let transfer = Transfer::new()?;
    let mut input = source(file)?;
    let mut specs = Vec::with_capacity(plan.count);
    for index in 0..plan.count {
        let plaintext = a::read_chunk(&mut input, &state, index)?;
        let ciphertext = a::chunk(&key, &room, plan, index, &plaintext, true)?;
        let spec = ChunkSpec::from_cipher(&ciphertext);
        let lease: UploadUrl = decode(
            relay
                .http
                .post(relay.endpoint(&format!("/v1/attachments/{}/chunks/{index}", plan.id))?)
                .bearer_auth(&session.token)
                .timeout(Duration::from_secs(35))
                .json(&spec)
                .send()
                .await?,
        )
        .await?;
        if let Some(put) = lease.put {
            let response = transfer
                .call(Method::PUT, put, Some(ciphertext.into()))
                .await?;
            // A timed-out conditional PUT may have completed; the publish HEAD recheck is mandatory.
            if response.status() != StatusCode::PRECONDITION_FAILED {
                response.error_for_status().map_err(|e| e.without_url())?;
            }
        }
        specs.push(spec);
    }
    ensure!(
        input.read(&mut [0])? == 0,
        "source grew; use a new upload state"
    );
    equivalent_for_publish(relay, &session, profile, &state, specs).await
}
async fn equivalent_for_publish(
    relay: &Relay,
    session: &Session,
    profile: &Profile,
    state: &Resume,
    chunks: Vec<ChunkSpec>,
) -> Result<()> {
    let room = profile.room()?;
    let plan = &state.plan;
    let key = bytes(&state.key)?;
    let manifest = a::seal(
        &key,
        b"manifest",
        &a::manifest_aad(&room, plan)?,
        &serde_json::to_vec(&state.manifest)?,
    )?;
    for attempt in 0..3 {
        let epoch: Epoch = decode(
            relay
                .http
                .get(relay.endpoint("/v1/epochs/active")?)
                .bearer_auth(&session.token)
                .timeout(Duration::from_secs(15))
                .send()
                .await?,
        )
        .await?;
        let epoch_key = epoch.key(profile)?;
        let wrap = a::seal(
            &epoch_key,
            b"file-key-wrap",
            &a::wrap_aad(&room, plan, epoch.number)?,
            &key,
        )?;
        let mut publication = Publication {
            plan: plan.clone(),
            epoch: epoch.number,
            sender: profile.member()?,
            wrap,
            manifest: manifest.clone(),
            stored_digest: a::sha(&serde_json::to_vec(&chunks)?),
            signature: String::new(),
        };
        publication.sign(profile)?;
        let body = Publish {
            publication,
            chunks: chunks.clone(),
        };
        let res = relay
            .http
            .post(relay.endpoint(&format!("/v1/attachments/{}/publish", plan.id))?)
            .bearer_auth(&session.token)
            .json(&body)
            .timeout(Duration::from_secs(90))
            .send()
            .await?;
        if res.status() == StatusCode::CONFLICT && attempt < 2 {
            let err: serde_json::Value = res.json().await?;
            if err.get("error").and_then(|s| s.as_str())
                == Some("active epoch changed; retry publication")
            {
                continue;
            }
            bail!(
                "attachment publication rejected: {}",
                err.get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("conflict")
            );
        }
        let posted: Posted = decode(res).await?;
        return print_json(
            &serde_json::json!({"attachment_id":plan.id,"cursor":posted.cursor,"epoch":epoch.number}),
        );
    }
    unreachable!()
}
pub(super) async fn download(
    relay: &Relay,
    profile: &Profile,
    id: &str,
    output: &Path,
) -> Result<()> {
    let _: [u8; 32] = bytes(id)?;
    ensure!(!output.exists(), "output already exists");
    let room = profile.room()?;
    let session = relay.session(profile).await?;
    let path = format!("/v1/attachments/{id}");
    let publication: Publication = decode(
        relay
            .http
            .get(relay.endpoint(&path)?)
            .bearer_auth(&session.token)
            .timeout(Duration::from_secs(15))
            .send()
            .await?,
    )
    .await?;
    ensure!(publication.plan.id == id, "attachment ID mismatch");
    publication.verify(&room)?;
    let epoch: Epoch = decode(
        relay
            .http
            .get(relay.endpoint(&format!("/v1/epochs/{}", publication.epoch))?)
            .bearer_auth(&session.token)
            .timeout(Duration::from_secs(15))
            .send()
            .await?,
    )
    .await?;
    ensure!(
        epoch.number == publication.epoch
            && epoch.envelopes.boxes.contains_key(&publication.sender.id),
        "invalid publication epoch or sender"
    );
    let key: [u8; 32] = a::unseal(
        &epoch.key(profile)?,
        b"file-key-wrap",
        &a::wrap_aad(&room, &publication.plan, publication.epoch)?,
        &publication.wrap,
    )?
    .try_into()
    .map_err(|_| anyhow::anyhow!("invalid file key"))?;
    let plan = &publication.plan;
    let manifest: a::Manifest = serde_json::from_slice(&a::unseal(
        &key,
        b"manifest",
        &a::manifest_aad(&room, plan)?,
        &publication.manifest,
    )?)?;
    manifest.verify(plan)?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut disk = tempfile::NamedTempFile::new_in(parent)?;
    let transfer = Transfer::new()?;
    let mut hash = Sha256::new();
    let mut stored = Vec::with_capacity(plan.count);
    let mut size = 0;
    for index in 0..plan.count {
        let lease: a::SignedObject = decode(
            relay
                .http
                .get(relay.endpoint(&format!("{path}/chunks/{index}"))?)
                .bearer_auth(&session.token)
                .timeout(Duration::from_secs(15))
                .send()
                .await?,
        )
        .await?;
        let mut res = transfer
            .call(Method::GET, lease, None)
            .await?
            .error_for_status()
            .map_err(|e| e.without_url())?;
        let expected = plan.length(index)? as usize;
        let mut body = Vec::with_capacity(expected);
        while let Some(buf) = res.chunk().await.map_err(|e| e.without_url())? {
            ensure!(
                buf.len() <= expected - body.len(),
                "ciphertext longer than expected"
            );
            body.extend_from_slice(&buf);
        }
        ensure!(body.len() == expected, "truncated ciphertext");
        let plaintext = a::chunk(&key, &room, plan, index, &body, false)?;
        stored.push(ChunkSpec::from_cipher(&body));
        hash.update(&plaintext);
        size += plaintext.len() as u64;
        disk.write_all(&plaintext)?;
    }
    ensure!(
        size == manifest.size && hex::encode(hash.finalize()) == manifest.sha256,
        "full file integrity check failed"
    );
    ensure!(
        a::sha(&serde_json::to_vec(&stored)?) == publication.stored_digest,
        "signed ciphertext inventory mismatch"
    );
    disk.as_file().sync_all()?;
    disk.persist_noclobber(output).map_err(|err| err.error)?;
    print_json(
        &serde_json::json!({"attachment_id":id,"name":manifest.name,"size":size,"sha256":manifest.sha256}),
    )
}
