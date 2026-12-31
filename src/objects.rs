use crate::attachment::{ChunkSpec, Plan, SignedObject, sha};
use anyhow::{Context, Result, ensure};
use hmac::{Hmac, Mac};
use reqwest::{Client, Response, StatusCode, Url, redirect::Policy};
use sha2::Sha256;
use std::{collections::BTreeMap, time::Duration};
use time::{OffsetDateTime, macros::format_description};

pub const LEASE_SECONDS: i64 = 300;
#[derive(Clone)]
pub struct Store {
    endpoint: Url,
    bucket: String,
    region: String,
    access: String,
    secret: String,
    client: Client,
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("set {name}"))
}
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && s != "."
        && s != ".."
}
pub fn checked_url(s: &str) -> Result<Url> {
    let url = Url::parse(s)?;
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
        "object URL must use HTTPS except on loopback"
    );
    ensure!(
        url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "invalid object URL"
    );
    Ok(url)
}
fn object_client() -> reqwest::ClientBuilder {
    Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
}
pub fn client() -> Result<Client> {
    Ok(object_client()
        .read_timeout(Duration::from_secs(30))
        .build()?)
}
impl Store {
    pub fn from_env() -> Result<Option<Self>> {
        let Ok(value) = std::env::var("ANT_S3_ENDPOINT") else {
            return Ok(None);
        };
        let endpoint = checked_url(&value)?;
        ensure!(
            endpoint.query().is_none() && endpoint.path() == "/",
            "S3 endpoint must be an origin without a path or query"
        );
        let bucket = env("ANT_S3_BUCKET")?;
        let access = env("ANT_S3_ACCESS_KEY_ID")?;
        let secret = env("ANT_S3_SECRET_ACCESS_KEY")?;
        let region = std::env::var("ANT_S3_REGION").unwrap_or_else(|_| "auto".into());
        ensure!(
            token(&bucket) && token(&access) && token(&region) && !secret.is_empty(),
            "invalid S3 configuration"
        );
        Ok(Some(Self {
            endpoint,
            bucket,
            region,
            access,
            secret,
            client: client()?,
        }))
    }
    fn signed(
        &self,
        method: &str,
        plan: &Plan,
        index: usize,
        mut headers: BTreeMap<String, String>,
    ) -> Result<SignedObject> {
        plan.length(index)?;
        let path = format!("/{}/transfers/{}/chunks/{}", self.bucket, plan.id, index);
        let url = self.endpoint.join(&path)?;
        let hostname = url.host_str().context("missing endpoint host")?;
        let host = match url.port() {
            Some(p) => format!("{hostname}:{p}"),
            None => hostname.to_owned(),
        };
        headers.insert("host".into(), host);
        let date = OffsetDateTime::now_utc();
        let ts = date.format(format_description!(
            "[year][month][day]T[hour][minute][second]Z"
        ))?;
        let day = &ts[..8];
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let fields = headers.keys().cloned().collect::<Vec<_>>().join(";");
        let canonical_headers = headers
            .iter()
            .map(|(k, v)| format!("{k}:{v}\n"))
            .collect::<String>();
        let query = BTreeMap::from([
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string()),
            ("X-Amz-Credential", format!("{}/{}", self.access, scope)),
            ("X-Amz-Date", ts.clone()),
            ("X-Amz-Expires", LEASE_SECONDS.to_string()),
            ("X-Amz-SignedHeaders", fields.clone()),
        ])
        .iter()
        .map(|(k, v)| format!("{k}={}", encoded(v)))
        .collect::<Vec<_>>()
        .join("&");
        let canonical =
            format!("{method}\n{path}\n{query}\n{canonical_headers}\n{fields}\nUNSIGNED-PAYLOAD");
        let signing = format!(
            "AWS4-HMAC-SHA256\n{ts}\n{scope}\n{}",
            sha(canonical.as_bytes())
        );
        let day_key = mac(format!("AWS4{}", self.secret).as_bytes(), day.as_bytes())?;
        let region = mac(&day_key, self.region.as_bytes())?;
        let svc = mac(&region, b"s3")?;
        let key = mac(&svc, b"aws4_request")?;
        let signature = hex::encode(mac(&key, signing.as_bytes())?);
        headers.remove("host");
        Ok(SignedObject {
            url: format!("{url}?{query}&X-Amz-Signature={signature}"),
            headers,
        })
    }
    pub async fn delete(&self, plan: &Plan, index: usize) -> Result<()> {
        let signed = self.signed("DELETE", plan, index, BTreeMap::new())?;
        let response = self
            .client
            .delete(signed.url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| e.without_url())?;
        ensure!(
            response.status().is_success() || response.status() == StatusCode::NOT_FOUND,
            "object deletion failed"
        );
        Ok(())
    }
    pub fn get(&self, plan: &Plan, index: usize) -> Result<SignedObject> {
        self.signed("GET", plan, index, BTreeMap::new())
    }
    pub fn put(&self, plan: &Plan, index: usize, spec: &ChunkSpec) -> Result<SignedObject> {
        spec.validate()?;
        let headers = BTreeMap::from([
            ("content-length".into(), plan.length(index)?.to_string()),
            ("content-md5".into(), spec.md5.clone()),
            ("if-none-match".into(), "*".into()),
            ("x-amz-meta-sha256".into(), spec.sha256.clone()),
        ]);
        self.signed("PUT", plan, index, headers)
    }
    pub async fn check(&self, plan: &Plan, index: usize, spec: &ChunkSpec) -> Result<bool> {
        let signed = self.signed("HEAD", plan, index, BTreeMap::new())?;
        let res = self
            .client
            .head(&signed.url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| e.without_url())?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let res = res.error_for_status().map_err(|e| e.without_url())?;
        let length = res
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let sha = res
            .headers()
            .get("x-amz-meta-sha256")
            .and_then(|v| v.to_str().ok());
        let etag = res
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(|e| e.trim_matches('"'));
        ensure!(
            sha == Some(&*spec.sha256)
                && etag == Some(&*spec.etag()?)
                && length == Some(plan.length(index)?),
            "stored chunk differs from upload"
        );
        Ok(true)
    }
}
fn mac(key: &[u8], msg: &[u8]) -> Result<[u8; 32]> {
    let mut a = Hmac::<Sha256>::new_from_slice(key)?;
    a.update(msg);
    Ok(a.finalize().into_bytes().into())
}
fn encoded(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

pub struct Transfer {
    standard: Client,
    upload: Client,
    #[cfg(feature = "object-http3")]
    h3: Option<Client>,
}
impl Transfer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            standard: client()?,
            // reqwest starts the response read timer while the body is still
            // being sent. A 10 MiB PUT at 2 Mbps takes about 42 seconds.
            // Keep the 90-second request deadline and the connect timeout.
            upload: object_client().build()?,
            #[cfg(feature = "object-http3")]
            h3: Client::builder()
                .redirect(Policy::none())
                .http3_prior_knowledge()
                .connect_timeout(Duration::from_secs(2))
                .build()
                .ok(),
        })
    }
    pub async fn call(
        &self,
        method: reqwest::Method,
        signed: SignedObject,
        body: Option<reqwest::Body>,
    ) -> Result<Response> {
        let url = checked_url(&signed.url)?;
        let allowed = [
            "content-length",
            "content-md5",
            "if-none-match",
            "x-amz-meta-sha256",
        ];
        ensure!(
            signed.headers.keys().all(|h| allowed.contains(&h.as_str())),
            "unexpected object headers"
        );
        let build = |client: &Client| {
            let mut req = client
                .request(method.clone(), url.clone())
                .timeout(Duration::from_secs(90));
            for (k, v) in &signed.headers {
                req = req.header(k, v)
            }
            if let Some(b) = body.as_ref().and_then(|b| b.as_bytes()) {
                req = req.body(b.to_vec())
            }
            req
        };
        #[cfg(feature = "object-http3")]
        if url.scheme() == "https"
            && let Some(h3) = &self.h3
            && let Ok(Ok(res)) = tokio::time::timeout(
                Duration::from_secs(5),
                build(h3).version(reqwest::Version::HTTP_3).send(),
            )
            .await
        {
            return Ok(res);
        }
        let client = if method == reqwest::Method::PUT {
            &self.upload
        } else {
            &self.standard
        };
        Ok(build(client).send().await.map_err(|e| e.without_url())?)
    }
}
