#!/usr/bin/env bash
# Build the browser version and zip it:  $DIST/gridcraft-web-<version>.zip
#
# Usage: packaging/web/package.sh [--skip-build | --reproducible]
#
# Needs: trunk (brew install trunk / cargo install trunk --locked) and the wasm32-unknown-unknown
# target. The zip holds a self-contained static site in gridcraft-web-<version>/ that works
# from any URL path and inside an <iframe>. Hosting notes: packaging/web/README.md.
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"

reproducible=false
trunk_args=()
if [[ "${1:-}" == "--reproducible" ]]; then
  [[ $# == 1 ]] || { echo "error: --reproducible requires a fresh build and takes no other arguments" >&2; exit 1; }
  reproducible=true
  : "${HOME:?--reproducible needs HOME to remap build paths}"
  ROOT=$(cd "$ROOT" && pwd -P)
  DIST=$(cd "$DIST" && pwd -P)
  # Drop ambient build overrides, leaving toolchain, Cargo home and network settings alone.
  # CARGO_BUILD_JOBS survives: it only sets parallelism, which doesn't change the output.
  jobs=${CARGO_BUILD_JOBS-}
  for name in ${!TRUNK_@} ${!CARGO_PROFILE_@} ${!CARGO_BUILD_@} \
    ${!CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_@} CARGO_INCREMENTAL \
    ${!WASM_BINDGEN_@} ${!BINARYEN_@}; do
    unset "$name"
  done
  if [[ -n "$jobs" ]]; then export CARGO_BUILD_JOBS=$jobs; fi
  # Keep build-script output paths under the remapped checkout.
  export CARGO_TARGET_DIR="$ROOT/target"
  # Use the Trunk 0.22.2 default. A PATH binary must report this version;
  # otherwise Trunk uses its cached copy or downloads the pinned release.
  export TRUNK_TOOLS_WASM_OPT=version_131
  trunk_args+=(--locked)
  # Cargo prefers these flags to RUSTFLAGS. Later mappings override broader ones.
  CARGO_ENCODED_RUSTFLAGS=$(printf '%s\x1f' \
    "--remap-path-prefix=$HOME=/build/home" \
    "--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/build/cargo" \
    "--remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/build/rustup" \
    "--remap-path-prefix=$ROOT=/build/gridcraft")
  export CARGO_ENCODED_RUSTFLAGS=${CARGO_ENCODED_RUSTFLAGS%$'\x1f'}
elif [[ "${2:-}" == "--reproducible" ]]; then
  echo "error: --reproducible cannot be combined with another option" >&2
  exit 1
fi
HERE="$ROOT/packaging/web"

SITE="$ROOT/dist/web"
if [[ "${1:-}" != "--skip-build" ]]; then
  command -v trunk >/dev/null || { echo "error: trunk not found (cargo install trunk --locked)" >&2; exit 1; }
  [[ -f "$ROOT/apps/gridcraft-web/index.html" ]] || { echo "error: apps/gridcraft-web/index.html missing (the web app isn't set up yet)" >&2; exit 1; }
  # --dist/--public-url here, so the output doesn't depend on Trunk.toml (which should agree:
  # public_url = "./").
  (cd "$ROOT/apps/gridcraft-web" && trunk build --release --dist "$SITE" --public-url ./ ${trunk_args[@]+"${trunk_args[@]}"})
fi

[[ -f "$SITE/index.html" ]] || { echo "error: $SITE/index.html missing; run without --skip-build" >&2; exit 1; }
# Paths must be relative so the site works under any prefix (public_url = "./" in Trunk.toml).
if grep -Eq '(src|href)="/[^/]' "$SITE/index.html"; then
  echo "error: $SITE/index.html has root-absolute URLs; it would break when served from a sub-path" >&2
  exit 1
fi

NAME="gridcraft-web-$VERSION"
WORK="$CARGO_TARGET_DIR/web-package"
rm -rf "$WORK"
mkdir -p "$WORK/$NAME"
cp -R "$SITE/." "$WORK/$NAME/"
# Sample server configs (MIME type, caching, compression); harmless where unused.
cp "$HERE/_headers" "$HERE/.htaccess" "$WORK/$NAME/"
cp "$HERE/README.md" "$WORK/$NAME/HOSTING.md"
copy_docs "$WORK/$NAME"
rm -f "$DIST/$NAME.zip"
if $reproducible; then
  (cd "$ROOT" && cargo run --locked -p xtask --no-default-features --release -- web-zip "$WORK/$NAME" "$DIST/$NAME.zip")
else
  (cd "$WORK" && zip -qr9 "$DIST/$NAME.zip" "$NAME")
fi
echo "wrote $DIST/$NAME.zip"
ls -lh "$DIST/$NAME.zip"
