#!/bin/bash
# Write the third-party notices for one of coversync's programs: the
# licenses of the Rust crates compiled into it (from Cargo.lock, with
# cargo-about) and of what else it includes: coversyncd the npm packages in
# its web UI (as the UI build lists them: build the UI first), and
# coversync-desktop a font.
#
#   packaging/notices/generate.sh coversyncd|coversync|coversync-desktop OUT_FILE
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

program=$1 note=
case $program in
  coversyncd) crate=crates/coversyncd; includes='Rust crates and npm packages' ;;
  coversync) crate=crates/coversync-cli; includes='Rust crates' ;;
  coversync-desktop)
    crate=apps/desktop-linux
    includes='Rust crates and the font'
    note=" Qt is not
included: the app uses the system's."
    ;;
  *) echo "unknown program: $program" >&2; exit 1 ;;
esac

{
  title="Third-party software in $program"
  cat <<EOF
$title
${title//?/=}

$program includes the $includes below, each under the
license shown with it. coversync itself is licensed under the GNU Affero
General Public License, version 3 or later.$note

Rust crates
===========

EOF
  cargo about generate --frozen -c "$here/about.toml" \
    -m "$root/$crate/Cargo.toml" "$here/about.hbs"
  case $program in
    coversyncd)
      printf '\nWeb UI\n======\n\n'
      node "$here/web.mjs" "$root/web/.svelte-kit/bundled-packages.json"
      ;;
    coversync-desktop)
      printf '\nInter (font)\n============\n\n'
      cat "$root/apps/desktop-linux/ui/fonts/OFL.txt"
      ;;
  esac
} > "$2"
