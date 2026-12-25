#!/bin/bash
# Write the third-party notices for one of coversync's programs: the
# licenses of the Rust crates compiled into it (from Cargo.lock, with
# cargo-about) and, for coversyncd, of the npm packages in its web UI (as
# the UI build lists them: build the UI first).
#
#   packaging/notices/generate.sh OUT_FILE             coversyncd
#   packaging/notices/generate.sh --agent OUT_FILE     coversync, the sync agent
#   packaging/notices/generate.sh --desktop OUT_FILE   coversync-desktop, the app
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

if [[ ${1:-} == --agent ]]; then
  {
    cat <<'EOF'
Third-party software in coversync's sync agent
==============================================

coversync, the sync agent, includes the Rust crates below, each under the
license shown with it. coversync itself is licensed under the GNU Affero
General Public License, version 3 or later.

Rust crates
===========

EOF
    cargo about generate --frozen -c "$here/about.toml" \
      -m "$root/crates/coversync-cli/Cargo.toml" "$here/about.hbs"
  } > "$2"
  exit
fi

if [[ ${1:-} == --desktop ]]; then
  {
    cat <<'EOF'
Third-party software in coversync's desktop app
===============================================

coversync-desktop includes the Rust crates and the font below, each under the
license shown with it. coversync itself is licensed under the GNU Affero
General Public License, version 3 or later. Qt is not included: the app uses
the system's.

Rust crates
===========

EOF
    cargo about generate --frozen -c "$here/about.toml" \
      -m "$root/apps/desktop-linux/Cargo.toml" "$here/about.hbs"
    cat <<'EOF'

Inter (font)
============

EOF
    cat "$root/apps/desktop-linux/ui/fonts/OFL.txt"
  } > "$2"
  exit
fi

bundled=$root/web/.svelte-kit/bundled-packages.json
if [[ ! -f $bundled ]]; then
  echo "$bundled is missing: build the UI first (cd web && pnpm build)." >&2
  exit 1
fi

{
  cat <<'EOF'
Third-party software in coversync
=================================

coversyncd includes the Rust crates and npm packages below, each under the
license shown with it. coversync itself is licensed under the GNU Affero
General Public License, version 3 or later.

Rust crates
===========

EOF
  cargo about generate --frozen -c "$here/about.toml" \
    -m "$root/crates/coversyncd/Cargo.toml" "$here/about.hbs"
  cat <<'EOF'

Web UI
======

EOF
  node "$here/web.mjs" "$bundled"
} > "$1"
