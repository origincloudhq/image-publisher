#!/usr/bin/env bash
# Records the vendor responses the offline tests replay, under
# tests/fixtures/<host>/<path> (a directory URL is stored as index.html).
# Run it from the repository root; needs curl. Re-run to refresh the snapshot,
# then review the diff: the tests' expected values follow the recorded builds.
set -euo pipefail

root="tests/fixtures"

save() { # save <url>
  local url=$1 path=${1#https://}
  [[ $path == */ ]] && path="${path}index.html"
  mkdir -p "$root/$(dirname "$path")"
  curl -fsS --retry 3 "$url" -o "$root/$path"
}

# Ubuntu: index, then checksum file, signature and manifest of the two newest
# release-<date>/ builds (the previous one feeds the security-update check).
ubuntu() { # ubuntu <index url> <manifest name>
  local index=$1 manifest=$2
  save "$index"
  local dirs
  dirs=$(grep -o 'release-[0-9]\{8\}\(\.[0-9]*\)\?/' "$root/${index#https://}index.html" | sort -uV | tail -2)
  for d in $dirs; do
    save "${index}${d}SHA256SUMS"
    save "${index}${d}SHA256SUMS.gpg"
    save "${index}${d}${manifest}"
  done
}

ubuntu https://cloud-images.ubuntu.com/releases/noble/ ubuntu-24.04-server-cloudimg-amd64.manifest
ubuntu https://cloud-images.ubuntu.com/releases/jammy/ ubuntu-22.04-server-cloudimg-amd64.manifest
ubuntu https://cloud-images.ubuntu.com/minimal/releases/noble/ ubuntu-24.04-minimal-cloudimg-amd64.manifest
ubuntu https://cloud-images.ubuntu.com/minimal/releases/jammy/ ubuntu-22.04-minimal-cloudimg-amd64.manifest

# AlmaLinux: one checksum file and detached signature next to the images.
alma=https://repo.almalinux.org/almalinux/9/cloud/x86_64/images/
save "$alma"
save "${alma}CHECKSUM"
save "${alma}CHECKSUM.asc"

# Rocky: one checksum file and detached signature per image.
rocky=https://dl.rockylinux.org/pub/rocky/9/images/x86_64/
save "$rocky"
img=$(grep -o 'Rocky-9-GenericCloud-Base-[0-9.]*-[0-9]\{8\}\.[0-9]*\.x86_64\.qcow2"' "$root/${rocky#https://}index.html" | tr -d '"' | sort -V | tail -1)
save "${rocky}${img}.CHECKSUM"
save "${rocky}${img}.CHECKSUM.asc"

# Origin Linux, standing for our own images: index, checksum file and
# signature of the newest build.
ol=https://packages.origincloud.eu/images/origin-linux-13/
save "${ol}index.html"
d=$(grep -o 'release-[0-9]\{8\}\(\.[0-9]*\)\?/' "$root/${ol#https://}index.html" | sort -uV | tail -1)
save "${ol}${d}SHA256SUMS"
save "${ol}${d}SHA256SUMS.asc"
