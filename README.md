# image-publisher

Publishes vendors' cloud images and our own, unchanged and signature-checked, as Origin Cloud public image families, and keeps them current.

A *family* is a stable name such as `ubuntu-24-04` that launches the family's current image. This repository notices a new vendor build, checks that it really is the vendor's, publishes it, probes it and promotes it. `check` covers the vendor side; `run` does the whole cycle.

## What `check` does

```
image-publisher check [--catalog catalog.yaml] [--published digests.json]
                      [--family <slug>]... [--verify-download]
```

For every family in the catalog it:

1. fetches the vendor's checksum file and its signature, and verifies the signature against the key pinned in this repository;
2. finds the newest build and its **dated, unchanging URL**, never a moving name such as `latest` or `current`;
3. reports the family, URL, SHA-256 digest, build date and verification result as JSON.

The exit status is `0` when every family is verified, `1` when any is not, `2` for a usage or catalog error. One family failing never stops the others from being checked.

```json
{
  "families": [
    {
      "family": "almalinux-9",
      "url": "https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/AlmaLinux-9-GenericCloud-9.9-20261116.x86_64.qcow2",
      "sha256": "50e428e36083531995df84302268b95f0bf30db1d5e6b931f73dc40642dd77bb",
      "build_date": "2026-11-16",
      "verification": {
        "status": "verified",
        "reason": "signature of …/CHECKSUM checks against pinned key BF18AC2876178908D6E71267D36CB86CB86B3716"
      }
    }
  ]
}
```

### Verification result

| `status` | Meaning | `sha256` |
|---|---|---|
| `verified` | The checksum file's signature checks against the pinned key, and the digest comes from that file. (A `build` source is verified by the digest pinned in the catalog.) | reported |
| `unverified` | The source has no signature to check. It is never treated as good. | reported, not to be trusted |
| `failed` | The check ran and failed: a changed checksum file, a missing, forged or unreadable signature, a pinned key that does not match its fingerprint, an image the signed file does not list, an unreachable file. `reason` says which. | withheld |

A signature that the catalog expects but the vendor does not serve (HTTP 404) is `failed`, not `unverified`: a stripped signature must not downgrade a family. `unverified` is only for a catalog entry that has no `signature` at all.

### New builds: `--published`

`--published <file>` takes the digest last published per family, a JSON (or YAML) map of slug to SHA-256, optionally prefixed `sha256:`:

```json
{ "ubuntu-24-04": "04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94" }
```

Each family then also reports `published_sha256` and `new_build_waiting`. A new build is waiting only when the newest build is **verified** and its digest differs from the published one (or nothing was published yet). An unverified or failed build never waits.

### Ubuntu: why was this build made?

Ubuntu publishes a new build only when it carries a security update, otherwise at most once a week. For Ubuntu families `check` adds a `release` section, comparing the build's package manifest with the previous build's:

```json
"release": { "previous_build": "release-20261106", "days_since_previous": 3,
             "changed_packages": 1, "reason": "security" }
```

* `security`: built less than a week after the previous build, with changed packages. Ubuntu does that only for a security update.
* `scheduled`: built a week or more after the previous one, with changed packages: the weekly build.
* `unknown`: the manifests could not be compared (or show no change).

The manifests do not mark security updates, so the reason is **inferred from that cadence**, not read from the manifests. Both manifests are used only if they match the digests listed in their own build's signature-checked `SHA256SUMS`.

### `--verify-download`

Downloads each image and hashes it, to prove the reported URL serves the reported digest (a mismatch fails the family). It transfers gigabytes, so it is opt-in.

## `run`: publish, probe, promote, clean up

Once a day, for each family with a verified build:

1. If a public image of the family already records the build's digest and was promoted (or since replaced), there is nothing to do.
2. Otherwise the build is imported from its URL with its digest, snapshotted and registered as a public image that is **not** current.
3. The image is probed.
4. If the probe passes, it is promoted: it becomes current and the previous build is deprecated. If not, the family keeps its current image.

No state is kept locally. An image that was published but never promoted is probed again on the next run instead of being published twice, so a failing probe keeps alerting. It also means a build that failed once and passes later is promoted.

A failed registration leaves its volume and snapshot behind, and a failed import or snapshot its volume. The cleanup below deletes them.

### Obsolete builds

After publishing, each run does this per family:

1. Deletes the public image of every obsolete build, except the family's two newest builds, which are always kept.
2. Unprotects and deletes the snapshots of builds that have no public image any more.
3. When the platform refuses because volumes are still cloned from a snapshot, keeps it and tries again on a later run. This is not an error, and clones are never flattened.
4. Deletes the staging volumes that no snapshot was taken of any more, and lists them in the report as `cleanup.deleted_volumes`.

The platform refuses to delete a volume while a snapshot of it exists, so a published build's staging volume stays as long as its snapshot, and goes in the run that deletes the snapshot. A volume left by a run that failed before its snapshot existed goes in that same run. A failed deletion is reported and tried again on the next run.

Snapshots are found by the tags `run` gives them (`image-publisher-family`, `image-publisher-sha256`). Staging volumes carry the same tags. Untagged snapshots are never touched, an untagged volume is deleted only right after the tagged snapshot taken of it, and an obsolete image with no tagged snapshot is kept and reported.

With a metrics URL set, each run pushes two gauges per family to that Prometheus Pushgateway (job `image_publisher`, grouping label `family`): `image_publisher_clone_kept_snapshots` and `image_publisher_clone_kept_snapshot_bytes` (provisioned size). They are for capacity planning; a failed push is only logged.

| Setting (environment) | |
|---|---|
| `IMAGE_PUBLISHER_OPERATOR_URL` | the operator API |
| `IMAGE_PUBLISHER_PROJECT`, `_ZONE`, `_ORGANIZATION` | the staging project and zone for imports, and the project's organisation id |
| `IMAGE_PUBLISHER_PROBE_COMMAND` | the probe executable |
| `IMAGE_PUBLISHER_HEARTBEAT_URL` | the heartbeat for alerts |
| `IMAGE_PUBLISHER_METRICS_URL` | optional Prometheus Pushgateway |
| `IMAGE_PUBLISHER_STORAGE_URL`, `_METADATA_URL` | optional overrides |

Tokens come from the instance's metadata service, so the instance must run as a service account that may import into the staging project, list, unprotect and delete its snapshots, list and delete its volumes, and manage public images. No secret is stored. TLS trusts the system store (`SSL_CERT_FILE`).

### The probe command

`run` does not probe by itself, and **this repository does not ship a probe**. The configured executable takes no arguments, reads the image's id from `PROBE_IMAGE`, and writes exactly one `*.json` file into `PROBE_RESULTS_DIR`:

```json
{
  "result": "failed",
  "scenarios": [{"steps": [{"detail": "boots", "status": "failed", "error": "why"}], "cleanup": []}],
  "run_errors": []
}
```

The image passes only if `result` is `passed` and the exit status is 0. It must run inside the publisher's container, which carries `ssh` and `ssh-keygen` for it. Do not assume a shell.

### Alerts

After each finished run the heartbeat URL receives a `POST`. When anything needs attention it goes to `<url>/fail` with one line per problem: a failed signature or other check, a failed probe (naming the build and check), a failed platform call (cleanup included), and a build unpublished 7 days after its build date (2 days for a security build, Ubuntu only). Configure the heartbeat to expect a ping daily and alert after 2 days without one.

### Deployment

[`deploy/`](deploy) holds a systemd service and daily timer that run the container with host networking and the instance's trust store. Put the settings in `/etc/image-publisher/env` and the probe at `/etc/image-publisher/probe`, set `IMAGE_PUBLISHER_PROBE_COMMAND=/app/probe`, copy the units to `/etc/systemd/system/` and run `systemctl enable --now image-publisher.timer`.

## The catalog

`catalog.yaml` has one entry per family:

```yaml
- slug: almalinux-9          # the family's stable name
  default_user: almalinux
  boot_volume_gib: 10
  # config_schema_version: 1   # only for a family with a configuration schema
  source:
    kind: vendor             # or: build
    layout: dated_files      # or: release_dirs
    index_url: https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/
    image: '^AlmaLinux-9-GenericCloud-\d+\.\d+-(?P<date>\d{8})\.x86_64\.qcow2$'
    checksum_file: CHECKSUM
    signature:
      kind: detached         # or: inline
      file: CHECKSUM.asc
      key: {file: keys/almalinux-9.asc, fingerprint: BF18AC2876178908D6E71267D36CB86CB86B3716}
```

`config_schema_version` (an integer from 1) is for a family that has a versioned configuration schema on the platform: the version the family's images implement. It is sent with the registration; an entry without it sends none. The platform refuses a registration that lacks it for such a family, or names a version the family doesn't have, and the run reports the family as failed. So an operator creates the family and adds the schema version before the first run with the entry.

`default_user` is the account instances log in as. Only an entry with a `config_schema_version` may leave it out, for an image without a login user. None is sent then, and the platform records its own default, `cloud`; the family's launch rules are what refuse a login.

Two kinds of source:

* **`vendor`**: an index URL, the checksum file, its signature, and the vendor's signing key pinned in the repository (key file and fingerprint). The key file must have exactly the pinned fingerprint, or the family fails.
* **`build`**: an artifact URL and its SHA-256 digest (`url`, `sha256`). It is for artifacts without a signed index. The catalog does not use it.

Our own images, Origin Linux and the Kubernetes node images on it, are published like a vendor's: a `vendor` source reading `https://packages.origincloud.eu/images/<family>/index.html`, with each build's `SHA256SUMS` signed by our release key.

Vendor layouts:

| `layout` | Builds are | Used by |
|---|---|---|
| `release_dirs` | `release-<date>[.<rev>]/` directories next to the index, each with the image (`image` is its file name), the checksum file and its signature. The daily `current/` build is not a `release-*` directory and is never used. `manifest` names the package manifest for the Ubuntu check above. | Ubuntu, our own images |
| `dated_files` | dated files next to a moving `latest` name. `image` is a regular expression with a `date` group (`YYYYMMDD`) and optionally `rev`; the `latest` name has no date and never matches. | AlmaLinux, Rocky Linux |

`index_url` is the index's directory, ending in `/`, or its `index.html` where the server does not answer the directory itself (`packages.origincloud.eu`). Builds are relative to the directory either way.

`{image}` in `checksum_file` or a signature `file` stands for the build's file name (Rocky publishes a checksum and signature per image). Signatures are either `detached` (a separate file) or `inline` (the checksum file is clear-signed). Checksum files may be in the GNU format (`<digest> *<name>`) or the BSD format (`SHA256 (<name>) = <digest>`). A URL containing `latest` or `current` is refused wherever it would be reported.

| Family | Source | User | Boot volume |
|---|---|---|---|
| `ubuntu-24-04` | Ubuntu 24.04 server cloud image | `ubuntu` | 4 GiB |
| `ubuntu-22-04` | Ubuntu 22.04 server cloud image | `ubuntu` | 4 GiB |
| `ubuntu-24-04-minimal` | Ubuntu 24.04 Minimal | `ubuntu` | 4 GiB |
| `ubuntu-22-04-minimal` | Ubuntu 22.04 Minimal | `ubuntu` | 4 GiB |
| `almalinux-9` | AlmaLinux 9 GenericCloud | `almalinux` | 10 GiB |
| `rocky-9` | Rocky Linux 9 GenericCloud Base | `rocky` | 10 GiB |
| `origin-linux-13` | [Origin Linux](https://github.com/origincloudhq/origin-linux) 13 | `debian` | 4 GiB |
| `origin-linux-13-minimal` | Origin Linux 13, minimal | `debian` | 4 GiB |
| `origin-linux-13-container` | Origin Linux 13, container OS (configuration schema version 1) | none | 10 GiB |
| `kubernetes-1-35` | Kubernetes 1.35 node image on Origin Linux | `debian` | 10 GiB |
| `kubernetes-1-36` | Kubernetes 1.36 node image on Origin Linux | `debian` | 10 GiB |
| `kubernetes-1-37` | Kubernetes 1.37 node image on Origin Linux | `debian` | 10 GiB |

All are amd64.

## Pinned keys

The keys in [`keys/`](keys) are the only keys ever trusted; a signature by any other key fails. Replacing one is a reviewed change to this repository. The fingerprints are pinned in `catalog.yaml` too, and a key file with another fingerprint is refused. Key expiry and revocation are not evaluated.

| File | Key | Fingerprint | Where it came from |
|---|---|---|---|
| `keys/ubuntu-cloud-image.asc` | UEC Image Automatic Signing Key `<cdimage@ubuntu.com>` | `D2EB 4462 6FDD C30B 513D 5BB7 1A5D 6C4C 7DB8 7C81` | Fetched from `keyserver.ubuntu.com` by the fingerprint that issues the signatures on Ubuntu's current `SHA256SUMS.gpg` files (the `issuer fpr` in the signature packet). Neither Ubuntu's site nor a distribution package was reachable when it was pinned, so it was not cross-checked against a vendor-published copy; compare it with the `ubuntu-cloudimage-keyring` package before relying on it. |
| `keys/almalinux-9.asc` | AlmaLinux OS 9 `<packager@almalinux.org>` | `BF18 AC28 7617 8908 D6E7 1267 D36C B86C B86B 3716` | AlmaLinux's own key file, <https://repo.almalinux.org/almalinux/RPM-GPG-KEY-AlmaLinux-9>. It is the key that signs the `CHECKSUM` file. |
| `keys/rocky-9.asc` | Rocky Enterprise Software Foundation, Release key 2022 `<releng@rockylinux.org>` | `21CB 256A E16F C54C 6E65 2949 702D 426D 350D 275D` | Rocky's own key file, <https://dl.rockylinux.org/pub/rocky/RPM-GPG-KEY-Rocky-9>. It signs the per-image `.CHECKSUM` files. |
| `keys/origincloud-release.asc` | Origin Cloud Release `<release@origincloud.eu>` | `FEE6 FD74 A88C 5DB8 959F 5A1B 0BE6 AF84 2E0B 034A` | Our release key, <https://packages.origincloud.eu/origincloud-release.asc>. It has the fingerprint of the APT keyring built into Origin Linux. It signs our images' `SHA256SUMS` and expires on 2031-10-10. |

The AlmaLinux and Rocky keys were downloaded over HTTPS from the vendors' sites; the signatures they check are on the same hosts as the images, so the pinned copy is what separates "the vendor signed this" from "this host serves it".

## Development

```
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The tests replay recorded vendor responses from `tests/fixtures/<host>/<path>` (a directory URL is stored as `index.html`), so they do not depend on the vendors being reachable. `scripts/record-fixtures.sh` refreshes the recording; review the diff, because the tests' expected builds and digests follow it. `tests/fixtures/inline` holds a throwaway key and a clear-signed checksum file for the inline-signature tests.

CI (`.github/workflows/ci.yml`) runs fmt, clippy and the tests, builds the container image on every pull request, and publishes it to `ghcr.io/origincloudhq/image-publisher` from `main`. The image holds the binary, `catalog.yaml` and `keys/`:

```
docker run --rm ghcr.io/origincloudhq/image-publisher check
```
