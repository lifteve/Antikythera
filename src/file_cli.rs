use super::*;
use crate::attachment::{
    self as a, ChunkSpec, Editor, Epoch, Plan, Publication, Publish, Resume, Started, UploadUrl,
};
use crate::objects::Transfer;
use reqwest::{Method, StatusCode};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File};

pub(super) async fn editor(relay: &Relay, s: &Session) -> Result<Editor> {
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
    let next = install(relay, profile, &session, state, &allowed).await?;
    print_json(&serde_json::json!({"epoch":next,"members":allowed}))
}
pub(super) async fn install(
    relay: &Relay,
    profile: &Profile,
    session: &Session,
    state: Editor,
    allowed: &BTreeSet<String>,
) -> Result<i64> {
    let roster: Vec<_> = state
        .candidates
        .into_iter()
        .filter(|m| allowed.contains(&m.id))
        .collect();
    ensure!(
        roster.len() == allowed.len(),
        "unknown candidate fingerprint"
    );
    for member in &roster {
        member.verify(&profile.room()?)?;
    }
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
    Ok(next)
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
// Only relay control requests use this wrapper. Object leases have their own
// lifetime and must never receive a room bearer.
struct TransferSession<'a> {
    relay: &'a Relay,
    profile: &'a Profile,
    grant: TransferGrant,
}
impl<'a> TransferSession<'a> {
    async fn new(relay: &'a Relay, profile: &'a Profile) -> Result<Self> {
        let grant = TransferGrant::new(relay.session(profile).await?, relay.managed())?;
        Ok(Self {
            relay,
            profile,
            grant,
        })
    }
    async fn send(&mut self, request: reqwest::RequestBuilder) -> Result<Response> {
        self.grant
            .send(request, || self.relay.session(self.profile))
            .await
    }
}
struct TransferGrant {
    token: String,
    expires: Option<std::time::Instant>,
}
impl TransferGrant {
    fn new(session: Session, managed: bool) -> Result<Self> {
        // An old relay gives no reuse information. Its maximum lifetime
        // is the only time bound we can safely use in that case.
        let expires = if managed {
            let ms = session.remaining_ms.unwrap_or(120_000);
            ensure!(ms <= 120_000, "invalid managed room grant lifetime");
            Some(std::time::Instant::now() + Duration::from_millis(ms))
        } else {
            None
        };
        Ok(Self {
            token: session.token,
            expires,
        })
    }
    async fn send(
        &mut self,
        request: reqwest::RequestBuilder,
        renew: impl AsyncFnOnce() -> Result<Session>,
    ) -> Result<Response> {
        let Some(deadline) = self.expires else {
            return Ok(request.bearer_auth(&self.token).send().await?);
        };
        let first = request
            .try_clone()
            .context("attachment control request is not replayable")?;
        let response = first.bearer_auth(&self.token).send().await?;
        if response.status() != StatusCode::UNAUTHORIZED || std::time::Instant::now() < deadline {
            return Ok(response);
        }
        // Allocation and publish authorize before committing. A lost response,
        // generic proxy error, forbidden membership or second 401 is terminal.
        let rejected = response.error_for_status_ref().unwrap_err();
        if response.json::<serde_json::Value>().await.ok()
            != Some(serde_json::json!({"error":"authentication failed"}))
        {
            return Err(rejected.into());
        }
        let fresh = Self::new(renew().await?, true)?;
        ensure!(
            fresh.token != self.token
                && fresh.expires.is_some_and(|t| t > std::time::Instant::now()),
            "room grant was not renewed"
        );
        *self = fresh;
        Ok(request.bearer_auth(&self.token).send().await?)
    }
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
    let mut session = TransferSession::new(relay, profile).await?;
    let started: Started = decode(
        session
            .send(
                relay
                    .http
                    .post(relay.endpoint("/v1/attachments")?)
                    .json(plan)
                    .timeout(Duration::from_secs(15)),
            )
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
            session
                .send(
                    relay
                        .http
                        .post(
                            relay
                                .endpoint(&format!("/v1/attachments/{}/chunks/{index}", plan.id))?,
                        )
                        .timeout(Duration::from_secs(35))
                        .json(&spec),
                )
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
    equivalent_for_publish(relay, &mut session, profile, &state, specs).await
}
async fn equivalent_for_publish(
    relay: &Relay,
    session: &mut TransferSession<'_>,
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
            session
                .send(
                    relay
                        .http
                        .get(relay.endpoint("/v1/epochs/active")?)
                        .timeout(Duration::from_secs(15)),
                )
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
        let res = session
            .send(
                relay
                    .http
                    .post(relay.endpoint(&format!("/v1/attachments/{}/publish", plan.id))?)
                    .json(&body)
                    .timeout(Duration::from_secs(90)),
            )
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
// The directory name binds the cache to the already verified publication.
// Each complete chunk is its own checkpoint. Never trust the filename alone.
struct DownloadCache {
    dir: PathBuf,
    _lock: File,
}
impl DownloadCache {
    fn open(dir: PathBuf) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(e) = builder.create(&dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let meta = dir.symlink_metadata()?;
        ensure!(meta.is_dir(), "invalid download cache directory");
        #[cfg(unix)]
        let lock = {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.mode() & 0o077 == 0, "download cache must be private");
            let file = File::open(&dir)?;
            file.try_lock().context("download cache busy")?;
            let current = dir.symlink_metadata()?;
            let held = file.metadata()?;
            // A fresh file provides the effective owner's uid without a platform API.
            let owner = tempfile::tempfile_in(&dir)?.metadata()?.uid();
            ensure!(
                current.is_dir()
                    && current.dev() == held.dev()
                    && current.ino() == held.ino()
                    && held.mode() & 0o077 == 0
                    && held.uid() == owner,
                "invalid download cache owner or directory"
            );
            file
        };
        #[cfg(not(unix))]
        let lock = {
            let f = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(dir.join("lock"))?;
            f.try_lock().context("download cache busy")?;
            f
        };
        // A kill during a checkpoint can leave an incomplete ciphertext file.
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(".incoming-")
                && entry.file_type()?.is_file()
            {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(Self { dir, _lock: lock })
    }
    fn path(&self, index: usize) -> PathBuf {
        self.dir.join(format!("{index}.chunk"))
    }
    fn load(&self, index: usize, expected: usize) -> Result<Option<Vec<u8>>> {
        let path = self.path(index);
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(meta.is_file(), "invalid download cache entry");
        if meta.len() != expected as u64 {
            return Ok(None);
        }
        let mut data = Vec::with_capacity(expected);
        File::open(path)?
            .take(expected as u64 + 1)
            .read_to_end(&mut data)?;
        Ok((data.len() == expected).then_some(data))
    }
    fn save(&self, index: usize, body: &[u8]) -> Result<()> {
        let mut tmp = tempfile::Builder::new()
            .prefix(".incoming-")
            .tempfile_in(&self.dir)?;
        tmp.write_all(body)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.path(index)).map_err(|e| e.error)?;
        Ok(())
    }
    fn clear(self, count: usize) -> Result<()> {
        for index in 0..count {
            fs::remove_file(self.path(index))?;
        }
        #[cfg(not(unix))]
        fs::remove_file(self.dir.join("lock"))?;
        fs::remove_dir(self.dir)?;
        Ok(())
    }
}

// A named temporary file survives a fatal signal. Keep the inode anonymous
// until verification succeeds, then install it in one no-replace operation.
#[cfg(target_os = "linux")]
fn assembly_file(parent: &Path) -> Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    Ok(open(
        parent,
        OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .context("cannot create anonymous output; choose a directory supporting O_TMPFILE")?
    .into())
}

#[cfg(target_os = "linux")]
fn install_verified(file: File, output: &Path) -> Result<()> {
    use rustix::fs::{AtFlags, CWD, linkat};
    use std::os::fd::AsRawFd;
    // Unprivileged processes on older kernels need the procfs form.
    match linkat(&file, "", CWD, output, AtFlags::EMPTY_PATH) {
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::PERM) => {
            let source = format!("/proc/self/fd/{}", file.as_raw_fd());
            linkat(CWD, source, CWD, output, AtFlags::SYMLINK_FOLLOW)?;
        }
        result => result?,
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn assembly_file(parent: &Path) -> Result<File> {
    Ok(tempfile::tempfile_in(parent)?)
}

#[cfg(target_os = "macos")]
fn install_verified(file: File, output: &Path) -> Result<()> {
    use rustix::fs::{CWD, CloneFlags, fclonefileat};
    fclonefileat(&file, CWD, output, CloneFlags::empty()).context(
        "cannot clone verified output; choose a new path on a clone-capable volume such as APFS",
    )?;
    Ok(())
}

pub(super) async fn download(
    relay: &Relay,
    profile: &Profile,
    id: &str,
    output: &Path,
) -> Result<()> {
    let _: [u8; 32] = bytes(id)?;
    ensure!(
        output
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "output already exists or is inaccessible"
    );
    let room = profile.room()?;
    let mut session = TransferSession::new(relay, profile).await?;
    let path = format!("/v1/attachments/{id}");
    let publication: Publication = decode(
        session
            .send(
                relay
                    .http
                    .get(relay.endpoint(&path)?)
                    .timeout(Duration::from_secs(15)),
            )
            .await?,
    )
    .await?;
    ensure!(publication.plan.id == id, "attachment ID mismatch");
    publication.verify(&room)?;
    let epoch: Epoch = decode(
        session
            .send(
                relay
                    .http
                    .get(relay.endpoint(&format!("/v1/epochs/{}", publication.epoch))?)
                    .timeout(Duration::from_secs(15)),
            )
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
    let scope = a::sha(&serde_json::to_vec(&(
        "download-v1",
        relay.base.as_str(),
        relay.managed(),
        profile.id()?,
        &room,
        id,
        &publication,
    ))?);
    let cache = DownloadCache::open(parent.join(format!(".antikythera-download-{scope}")))?;
    let transfer = Transfer::new()?;
    for index in 0..plan.count {
        // Require fresh authorization even when no object GET is necessary.
        let lease: a::SignedObject = decode(
            session
                .send(
                    relay
                        .http
                        .get(relay.endpoint(&format!("{path}/chunks/{index}"))?)
                        .timeout(Duration::from_secs(15)),
                )
                .await?,
        )
        .await?;
        let expected = plan.length(index)? as usize;
        if cache
            .load(index, expected)?
            .is_some_and(|body| a::chunk(&key, &room, plan, index, &body, false).is_ok())
        {
            continue;
        }
        let mut res = transfer
            .call(Method::GET, lease, None)
            .await?
            .error_for_status()
            .map_err(|e| e.without_url())?;
        let mut body = Vec::with_capacity(expected);
        while let Some(buf) = res.chunk().await.map_err(|e| e.without_url())? {
            ensure!(
                buf.len() <= expected - body.len(),
                "ciphertext longer than expected"
            );
            body.extend_from_slice(&buf);
        }
        ensure!(body.len() == expected, "truncated ciphertext");
        a::chunk(&key, &room, plan, index, &body, false)?;
        cache.save(index, &body)?;
    }

    // Only assemble plaintext after the entire encrypted transfer is durable.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut disk = assembly_file(parent)?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let mut disk = tempfile::NamedTempFile::new_in(parent)?;
    let mut hash = Sha256::new();
    let mut stored = Vec::with_capacity(plan.count);
    let mut size = 0;
    for index in 0..plan.count {
        let body = cache
            .load(index, plan.length(index)? as usize)?
            .context("download cache changed during assembly")?;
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        disk.sync_all()?;
        install_verified(disk, output)?;
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        disk.as_file().sync_all()?;
        disk.persist_noclobber(output).map_err(|err| err.error)?;
    }
    if let Err(e) = cache.clear(plan.count) {
        eprintln!("warning: could not clean download cache: {e}");
    }
    print_json(
        &serde_json::json!({"attachment_id":id,"name":manifest.name,"size":size,"sha256":manifest.sha256}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::post};
    use std::sync::{Arc, Mutex};
    fn session(name: &str, ms: u64) -> Session {
        Session {
            token: name.to_owned(),
            remaining_ms: Some(ms),
        }
    }
    #[tokio::test]
    async fn renew_only_expired_managed_control_requests() -> Result<()> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let app = Router::new().route(
            "/publish",
            post(move |headers: HeaderMap, body: String| async move {
                log.lock().unwrap().push((
                    headers["authorization"].to_str().unwrap().to_owned(),
                    body.clone(),
                ));
                let status = if body == "removed" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::UNAUTHORIZED
                };
                let message = if body == "proxy" {
                    "other failure"
                } else {
                    "authentication failed"
                };
                (status, Json(serde_json::json!({"error":message})))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/publish", listener.local_addr()?);
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let request = |body: &'static str| client.post(&url).body(body);
        assert!(TransferGrant::new(session("invalid", 120001), true).is_err());
        for (managed, ms, body) in [
            (false, 0, "legacy"),
            (true, 120000, "early"),
            (true, 0, "removed"),
            (true, 0, "proxy"),
        ] {
            let mut grant = TransferGrant::new(session("original", ms), managed)?;
            let result = grant
                .send(request(body), async || panic!("unexpected renewal"))
                .await;
            if body == "proxy" {
                assert!(result.is_err());
            } else {
                assert!(result?.status().is_client_error());
            }
        }
        let mut grant = TransferGrant::new(session("expired", 0), true)?;
        assert!(
            grant
                .send(request("rejected"), async || bail!("login rejected"))
                .await
                .is_err()
        );
        assert!(
            grant
                .send(request("stale"), async || Ok(session("expired", 120000)))
                .await
                .is_err()
        );
        let result = grant
            .send(request("same body"), async || Ok(session("fresh", 120000)))
            .await?;
        assert_eq!(result.status(), StatusCode::UNAUTHORIZED);
        let rows = calls.lock().unwrap();
        assert_eq!(rows.len(), 8);
        assert_eq!(
            rows[6],
            ("Bearer expired".to_owned(), "same body".to_owned())
        );
        assert_eq!(rows[7], ("Bearer fresh".to_owned(), "same body".to_owned()));
        task.abort();
        Ok(())
    }
}
