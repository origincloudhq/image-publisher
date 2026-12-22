//! The client of Origin Cloud's APIs: the storage API imports and snapshots a
//! build and deletes snapshots and volumes, the operator API registers, lists, promotes and
//! deletes public images.
//!
//! Both tokens come from the instance's metadata service, asked for before
//! every call: it caches them, and the publisher keeps no credential. TLS
//! trusts the system's store (`SSL_CERT_FILE`), not built-in roots.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig};
use uuid::Uuid;

use crate::catalog::Family;
use crate::platform::{Build, Deletion, Platform, ProbeCheck, PublicImage, Snapshot, State};
use crate::probe;

const OPERATOR_AUDIENCE: &str = "origincloud:operator-api";
/// What turns a storage resource's name into its full name.
const STORAGE_NAME: &str = "//pvs.origincloudapis.eu/";
const ARCHITECTURE: &str = "X86_64";
/// How long one import, snapshot or protection may take.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const ATTEMPTS: u32 = 3;
/// What a volume and a snapshot are tagged with, so a later run knows what it is.
const FAMILY_TAG: &str = "image-publisher-family";
const DIGEST_TAG: &str = "image-publisher-sha256";
/// `google.rpc.Code.FAILED_PRECONDITION`.
const FAILED_PRECONDITION: i64 = 9;

/// The platform refused because of the resource's present state.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Refused(String);

pub struct Config {
    pub operator_url: String,
    pub storage_url: String,
    pub metadata_url: String,
    /// The staging project and zone builds are imported into.
    pub project: String,
    pub zone: String,
    /// The organisation of the staging project.
    pub organization: String,
    pub probe_command: PathBuf,
    /// Between two looks at an operation, and before a retry.
    pub poll_interval: Duration,
}

pub struct Cloud {
    config: Config,
    api: ureq::Agent,
    /// The metadata service is link-local: never through a proxy.
    metadata: ureq::Agent,
}

#[derive(Clone, Copy)]
enum Service {
    Operator,
    Storage,
}

#[derive(Deserialize)]
struct Images {
    images: Vec<Image>,
}

#[derive(Deserialize)]
struct Image {
    id: String,
    architecture: String,
    status: String,
    deprecate_time: Option<String>,
    family: Option<String>,
    is_family_current: bool,
    source_sha256: Option<String>,
    creation_time: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshots {
    #[serde(default)]
    snapshots: Vec<StoredSnapshot>,
    #[serde(default)]
    next_page_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSnapshot {
    name: String,
    #[serde(default)]
    tags: HashMap<String, String>,
    size_gib: Option<u64>,
    #[serde(default)]
    protection_state: String,
    source_volume: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Volumes {
    #[serde(default)]
    volumes: Vec<StoredVolume>,
    #[serde(default)]
    next_page_token: String,
}

#[derive(Deserialize)]
struct StoredVolume {
    name: String,
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Deserialize)]
struct Operation {
    name: String,
    #[serde(default)]
    done: bool,
    error: Option<Value>,
    response: Option<Value>,
}

impl Cloud {
    pub fn new(config: Config) -> Self {
        let api = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .new_agent();
        let metadata = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .proxy(None)
            .build()
            .new_agent();
        Self {
            config,
            api,
            metadata,
        }
    }

    fn token(&self, service: Service) -> Result<String> {
        let base = self.config.metadata_url.trim_end_matches('/');
        let session = self
            .metadata
            .put(format!("{base}/latest/api/token"))
            .header("X-Origincloud-Metadata-Token-TTL-Seconds", "300")
            .send_empty()?
            .body_mut()
            .read_to_string()?;
        let mut url = format!("{base}/latest/meta-data/service-account/token");
        if matches!(service, Service::Operator) {
            url = format!("{url}?audience={OPERATOR_AUDIENCE}");
        }
        let body = self
            .metadata
            .get(url)
            .header("X-Origincloud-Metadata-Token", session.trim())
            .call()?
            .body_mut()
            .read_to_string()?;
        let answer: Value = serde_json::from_str(&body)?;
        answer["access_token"]
            .as_str()
            .map(str::to_string)
            .context("the metadata service answered no access_token")
    }

    /// One call, repeated on a transport error or 503. Use it only when a
    /// repeat is safe (a `requestId`), or call once through `send`.
    fn call<T: DeserializeOwned>(
        &self,
        service: Service,
        request: Request,
        path: &str,
    ) -> Result<T> {
        let mut attempt = 1;
        loop {
            match self.send(service, request, path) {
                Err((true, _)) if attempt < ATTEMPTS => {
                    attempt += 1;
                    std::thread::sleep(self.config.poll_interval);
                }
                result => return result.map_err(|(_, e)| e),
            }
        }
    }

    /// The error says whether trying again may help.
    fn send<T: DeserializeOwned>(
        &self,
        service: Service,
        request: Request,
        path: &str,
    ) -> Result<T, (bool, anyhow::Error)> {
        let base = match service {
            Service::Operator => &self.config.operator_url,
            Service::Storage => &self.config.storage_url,
        };
        let url = format!("{}{path}", base.trim_end_matches('/'));
        let token = self
            .token(service)
            .context("cannot get a token from the metadata service")
            .map_err(|e| (false, e))?;
        let authorization = format!("Bearer {token}");
        let response = match request {
            Request::Get => self
                .api
                .get(&url)
                .header("Authorization", &authorization)
                .call(),
            Request::Delete => self
                .api
                .delete(&url)
                .header("Authorization", &authorization)
                .call(),
            Request::Post(body) => self
                .api
                .post(&url)
                .header("Authorization", &authorization)
                .header("Content-Type", "application/json")
                .send(body.to_string()),
        };
        let mut response = response.map_err(|e| (true, anyhow!("{path}: {e}")))?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| (true, anyhow!("{path}: {e}")))?;
        if !(200..300).contains(&status) {
            let message = format!("{path}: HTTP {status}: {text}");
            let refused = serde_json::from_str::<Value>(&text)
                .is_ok_and(|v| v["error"]["status"] == "FAILED_PRECONDITION");
            let error = if refused {
                Refused(message).into()
            } else {
                anyhow!(message)
            };
            return Err((status == 503, error));
        }
        // A 204 has no body.
        let text = if status == 204 { "null" } else { &text };
        serde_json::from_str(text).map_err(|e| (false, anyhow!("{path}: unreadable answer: {e}")))
    }

    fn zone_path(&self) -> String {
        format!(
            "/v1beta1/projects/{}/zones/{}",
            self.config.project, self.config.zone
        )
    }

    /// Reads every page of the staging zone's `collection`; `take` returns
    /// the page's next token.
    fn pages<T: DeserializeOwned>(
        &self,
        collection: &str,
        mut take: impl FnMut(T) -> String,
    ) -> Result<()> {
        let list = format!("{}/{collection}", self.zone_path());
        let mut path = list.clone();
        loop {
            let token = take(self.call(Service::Storage, Request::Get, &path)?);
            if token.is_empty() {
                return Ok(());
            }
            path = format!("{list}?pageToken={}", encode(&token));
        }
    }

    /// Starts a storage operation and waits for its resource. `path` or the
    /// request's body already carries a request id.
    fn operation(&self, request: Request, path: &str) -> Result<Value> {
        let mut operation: Operation = self.call(Service::Storage, request, path)?;
        let started = Instant::now();
        while !operation.done {
            ensure!(
                started.elapsed() < OPERATION_TIMEOUT,
                "{} did not finish in time",
                operation.name
            );
            std::thread::sleep(self.config.poll_interval);
            let poll = format!("/v1beta1/{}", operation.name);
            operation = self.call(Service::Storage, Request::Get, &poll)?;
        }
        if let Some(error) = operation.error {
            let message = format!("{} failed: {error}", operation.name);
            if error["code"] == FAILED_PRECONDITION {
                return Err(Refused(message).into());
            }
            bail!(message);
        }
        operation
            .response
            .with_context(|| format!("{} answered no resource", operation.name))
    }
}

#[derive(Clone, Copy)]
enum Request<'a> {
    Get,
    Post(&'a Value),
    Delete,
}

/// A query parameter's value, percent-encoded.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn request_id() -> String {
    Uuid::new_v4().to_string()
}

/// A field of a resource that must be there.
fn text<'a>(resource: &'a Value, field: &str) -> Result<&'a str> {
    resource[field]
        .as_str()
        .filter(|v| !v.is_empty())
        .with_context(|| format!("the storage API answered no {field}"))
}

impl Platform for Cloud {
    fn images(&self, family: &Family) -> Result<Vec<PublicImage>> {
        let all: Images = self.call(Service::Operator, Request::Get, "/v1/public-images")?;
        Ok(all
            .images
            .into_iter()
            .filter(|i| i.family.as_deref() == Some(&family.slug) && i.architecture == ARCHITECTURE)
            .filter_map(|i| {
                let state = if i.is_family_current {
                    State::Current
                } else if i.status != "AVAILABLE" || i.deprecate_time.is_some() {
                    State::Retired
                } else {
                    State::Unpromoted
                };
                Some(PublicImage {
                    name: i.id,
                    source_sha256: i.source_sha256?,
                    state,
                    obsolete: i.status == "OBSOLETE",
                    created: i.creation_time,
                })
            })
            .collect())
    }

    fn publish(&self, family: &Family, build: &Build) -> Result<String> {
        let zone = self.zone_path();
        let volume = self.operation(
            Request::Post(&json!({
                "volume": {
                    "sizeGib": family.boot_volume_gib,
                    "tags": {FAMILY_TAG: family.slug, DIGEST_TAG: build.sha256},
                },
                "sourceUrl": build.url,
                "sourceSha256": build.sha256,
                "requestId": request_id(),
            })),
            &format!("{zone}/volumes:import"),
        )?;
        // What is recorded on the image is what storage downloaded.
        let digest = text(&volume, "sourceSha256")?;
        ensure!(
            digest == build.sha256,
            "storage downloaded {digest}, not the expected {}",
            build.sha256
        );

        // Here the body is the snapshot itself, so the request id is a query
        // parameter.
        let source = format!("{STORAGE_NAME}{}", text(&volume, "name")?);
        let snapshot = self.operation(
            Request::Post(&json!({
                "sourceVolume": source,
                "tags": {FAMILY_TAG: family.slug, DIGEST_TAG: digest},
            })),
            &format!("{zone}/snapshots?requestId={}", request_id()),
        )?;
        let name = text(&snapshot, "name")?;
        self.operation(
            Request::Post(&json!({"requestId": request_id()})),
            &format!("/v1beta1/{name}:protect"),
        )?;
        let snapshot_id = name.rsplit('/').next().unwrap_or(name);

        let description = match &build.date {
            Some(date) => format!("{} ({date})", family.slug),
            None => family.slug.clone(),
        };
        let mut body = json!({
            "snapshot_org_id": self.config.organization,
            "description": description,
            "root_device_name": "vda",
            "block_device_specs": [{
                "device_name": "vda",
                "size_in_gib": family.boot_volume_gib,
                "snapshot_id": snapshot_id,
            }],
            "family": family.slug,
            "source_uri": build.url,
            "source_sha256": digest,
        });
        // Left out, not sent as null: the platform then applies its default
        // user, and refuses a schema version for a family without a schema.
        if let Some(user) = &family.default_user {
            body["default_user"] = json!(user);
        }
        if let Some(version) = family.config_schema_version {
            body["config_schema_version"] = json!(version);
        }
        // Not repeated: it has no request id, so a repeat could register twice.
        let image: Image = self
            .send(Service::Operator, Request::Post(&body), "/v1/public-images")
            .map_err(|(_, e)| e)?;
        Ok(image.id)
    }

    fn probe(&self, _: &Family, image: &str) -> Result<Vec<ProbeCheck>> {
        let results = std::env::temp_dir().join(format!("probe-{}", Uuid::new_v4()));
        std::fs::create_dir(&results)?;
        let checks = probe::run(&self.config.probe_command, image, &results);
        std::fs::remove_dir_all(&results).ok();
        checks
    }

    fn promote(&self, _: &Family, image: &str) -> Result<()> {
        // Promoting the current image again changes nothing, so a repeat is safe.
        let promoted: Image = self.call(
            Service::Operator,
            Request::Post(&json!({})),
            &format!("/v1/public-images/{image}/promote-family"),
        )?;
        ensure!(promoted.is_family_current, "{image} did not become current");
        Ok(())
    }

    fn delete_image(&self, image: &str) -> Result<()> {
        // Deleting an image that is gone succeeds, so a repeat is safe.
        self.call(
            Service::Operator,
            Request::Delete,
            &format!("/v1/public-images/{image}"),
        )
    }

    fn snapshots(&self, family: &Family) -> Result<Vec<Snapshot>> {
        let mut found = Vec::new();
        self.pages("snapshots", |page: Snapshots| {
            found.extend(page.snapshots.into_iter().filter_map(|s| {
                if s.tags.get(FAMILY_TAG) != Some(&family.slug) {
                    return None;
                }
                Some(Snapshot {
                    source_sha256: s.tags.get(DIGEST_TAG)?.clone(),
                    family: family.slug.clone(),
                    size_gib: s.size_gib.unwrap_or(family.boot_volume_gib.into()),
                    protected: s.protection_state != "UNPROTECTED",
                    source_volume: s.source_volume.map(|v| {
                        v.strip_prefix(STORAGE_NAME)
                            .map(str::to_string)
                            .unwrap_or(v)
                    }),
                    name: s.name,
                })
            }));
            page.next_page_token
        })?;
        Ok(found)
    }

    fn volumes(&self, family: &Family) -> Result<Vec<String>> {
        let mut found = Vec::new();
        self.pages("volumes", |page: Volumes| {
            found.extend(
                page.volumes
                    .into_iter()
                    .filter(|v| v.tags.get(FAMILY_TAG) == Some(&family.slug))
                    .map(|v| v.name),
            );
            page.next_page_token
        })?;
        Ok(found)
    }

    fn delete_volume(&self, volume: &str) -> Result<()> {
        self.operation(
            Request::Delete,
            &format!("/v1beta1/{volume}?requestId={}", request_id()),
        )?;
        Ok(())
    }

    fn delete_snapshot(&self, snapshot: &Snapshot) -> Result<Deletion> {
        let name = &snapshot.name;
        // A run that stopped between the two steps left it unprotected.
        if snapshot.protected {
            let unprotected = self.operation(
                Request::Post(&json!({"requestId": request_id()})),
                &format!("/v1beta1/{name}:unprotect"),
            );
            match unprotected {
                Err(e) if e.is::<Refused>() => return Ok(Deletion::HasClones),
                result => result?,
            };
        }
        self.operation(
            Request::Delete,
            &format!("/v1beta1/{name}?requestId={}", request_id()),
        )?;
        Ok(Deletion::Deleted)
    }
}
