#!/usr/bin/env bash
set -euo pipefail

verify_version() {
  local pkg="$1"
  local bin="$2"
  local installed expected actual reported
  installed="$(pacman -Q "$pkg")"
  expected="${installed#* }"
  expected="${expected#*:}"
  expected="${expected%-*}"
  actual="$("$bin" --version)"
  printf '%s\n' "$actual"
  reported="${actual#"$bin "}"
  reported="$(sed -E 's/-(alpha|beta|rc)\.?([0-9]*)$/\1\2/' <<< "$reported")"
  if [[ "$actual" != "$bin "* || "$reported" != "$expected" ]]; then
    echo "Installed ${installed}, but ${bin} --version reported: ${actual}" >&2
    exit 1
  fi
}

verify_version coversync coversyncd
coversyncd --help >/dev/null
verify_version coversync-agent coversync
coversync --help >/dev/null
verify_version coversync-desktop coversync-desktop
