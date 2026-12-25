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

# The app starts, without a display, and shows its own page: a Qt module that
# the package doesn't ask for only goes missing here. Chromium's sandbox needs
# more than a container gives it.
home="$(mktemp -d)"
HOME="$home" XDG_RUNTIME_DIR="$home" QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software \
  QTWEBENGINE_DISABLE_SANDBOX=1 QTWEBENGINE_CHROMIUM_FLAGS=--disable-gpu \
  QTWEBENGINE_REMOTE_DEBUGGING=127.0.0.1:9222 coversync-desktop > "$home/log" 2>&1 &
app=$!
shown=
for _ in {1..60}; do
  if curl -fs http://127.0.0.1:9222/json | grep -q '"url": "coversync://app/index.html"'; then
    shown=yes
    break
  fi
  sleep 0.5
done
kill "$app" || true
if ! wait "$app" || [[ -z "$shown" ]]; then
  echo "coversync-desktop didn't start and end as it should:" >&2
  cat "$home/log" >&2
  exit 1
fi
echo "coversync-desktop shows its page"
