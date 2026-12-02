//! The client of Origin Cloud's APIs: the storage API imports and snapshots a
//! build, the operator API registers, lists and promotes public images.
//!
//! Both tokens come from the instance's metadata service, asked for before
//! every call: it caches them, and the publisher keeps no credential. TLS
//! trusts the system's store (`SSL_CERT_FILE`), not built-in roots.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig};
use uuid::Uuid;

use crate::catalog::Family;
use crate::platform::{Build, Platform, ProbeCheck, PublicImage, State};
use crate::probe;

const OPERATOR_AUDIENCE: &str = "origincloud:operator-api";
const ARCHITECTURE: &str = "X86_64";
/// How long one import, snapshot or protection may take.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const ATTEMPTS: u32 = 3;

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

    /// One call, repeated on a transport error or 503. Pass a body only when
    /// a repeat is safe (a `requestId`), or call once through `send`.
    fn call<T: DeserializeOwned>(
        &self,
        service: Service,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        let mut attempt = 1;
        loop {
            match self.send(service, path, body) {
                Err((true, _)) if attempt < ATTEMPTS => {
                    attempt += 1;
                    std::thread::sleep(self.config.poll_interval);
                }
                result => return result.map_err(|(_, e)| e),
            }
        }
    }

    /// A `GET` without a body, otherwise a `POST`. The error says whether
    /// trying again may help.
    fn send<T: DeserializeOwned>(
        &self,
        service: Service,
        path: &str,
        body: Option<&Value>,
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
        let response = match body {
            None => self
                .api
                .get(&url)
                .header("Authorization", &authorization)
                .call(),
            Some(body) => self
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
            return Err((status == 503, anyhow!("{path}: HTTP {status}: {text}")));
        }
        serde_json::from_str(&text).map_err(|e| (false, anyhow!("{path}: unreadable answer: {e}")))
    }

    fn zone_path(&self) -> String {
        format!(
            "/v1beta1/projects/{}/zones/{}",
            self.config.project, self.config.zone
        )
    }

    /// Starts a storage operation and waits for its resource. `request` is the
    /// path and body, already carrying a request id.
    fn operation(&self, (path, body): (String, Value)) -> Result<Value> {
        let mut operation: Operation = self.call(Service::Storage, &path, Some(&body))?;
        let started = Instant::now();
        while !operation.done {
            ensure!(
                started.elapsed() < OPERATION_TIMEOUT,
                "{} did not finish in time",
                operation.name
            );
            std::thread::sleep(self.config.poll_interval);
            let poll = format!("/v1beta1/{}", operation.name);
            operation = self.call(Service::Storage, &poll, None)?;
        }
        if let Some(error) = operation.error {
            bail!("{} failed: {error}", operation.name);
        }
        operation
            .response
            .with_context(|| format!("{} answered no resource", operation.name))
    }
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
        let all: Images = self.call(Service::Operator, "/v1/public-images", None)?;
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
                })
            })
            .collect())
    }

    fn publish(&self, family: &Family, build: &Build) -> Result<String> {
        let zone = self.zone_path();
        let volume = self.operation((
            format!("{zone}/volumes:import"),
            json!({
                "volume": {"sizeGib": family.boot_volume_gib},
                "sourceUrl": build.url,
                "sourceSha256": build.sha256,
                "requestId": request_id(),
            }),
        ))?;
        // What is recorded on the image is what storage downloaded.
        let digest = text(&volume, "sourceSha256")?;
        ensure!(
            digest == build.sha256,
            "storage downloaded {digest}, not the expected {}",
            build.sha256
        );

        // Here the body is the snapshot itself, so the request id is a query
        // parameter.
        let source = format!("//pvs.origincloudapis.eu/{}", text(&volume, "name")?);
        let snapshot = self.operation((
            format!("{zone}/snapshots?requestId={}", request_id()),
            json!({"sourceVolume": source}),
        ))?;
        let name = text(&snapshot, "name")?;
        self.operation((
            format!("/v1beta1/{name}:protect"),
            json!({"requestId": request_id()}),
        ))?;
        let snapshot_id = name.rsplit('/').next().unwrap_or(name);

        let description = match &build.date {
            Some(date) => format!("{} ({date})", family.slug),
            None => family.slug.clone(),
        };
        let body = json!({
            "snapshot_org_id": self.config.organization,
            "description": description,
            "root_device_name": "vda",
            "block_device_specs": [{
                "device_name": "vda",
                "size_in_gib": family.boot_volume_gib,
                "snapshot_id": snapshot_id,
            }],
            "family": family.slug,
            "default_user": family.default_user,
            "source_uri": build.url,
            "source_sha256": digest,
        });
        // Not repeated: it has no request id, so a repeat could register twice.
        let image: Image = self
            .send(Service::Operator, "/v1/public-images", Some(&body))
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
            &format!("/v1/public-images/{image}/promote-family"),
            Some(&json!({})),
        )?;
        ensure!(promoted.is_family_current, "{image} did not become current");
        Ok(())
    }
}
