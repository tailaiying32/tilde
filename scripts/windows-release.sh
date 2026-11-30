#!/usr/bin/env bash
# Builds the Windows installer and adds it to the version's GitHub release:
# the installer for new installs (which is also what installed apps update
# with), and its entry in `latest.json`. Run it in Git Bash from the main
# folder, on main, with nothing unpushed. The Mac half comes from
# mac-release.sh on a Mac; either can go first, and each keeps the other's
# entry in `latest.json`.
#
#   ./scripts/windows-release.sh              ship the version already in the files
#   ./scripts/windows-release.sh --check      only check that everything is set up
#   ./scripts/windows-release.sh --no-upload  build and sign, but put nothing on GitHub
#
# The installer isn't code signed yet, so Windows shows "Windows protected your
# PC" until people pick "More info" then "Run anyway". The release notes say so.
#
# Updates are signed with the same key as the Mac's (see mac-release.sh): copy
# the file from the Mac to UPDATE_KEY_FILE (default: ~/.tauri/tilde-update.key).
# Its password is read from TAURI_SIGNING_PRIVATE_KEY_PASSWORD, else from the
# Windows Credential Manager entry named in UPDATE_CREDENTIAL (default:
# TildeUpdateKey), else asked for. Each is checked against the key before the
# build starts; one typed in that works is saved there, so it's asked for once. On the Mac it's the Keychain
# entry of the same name: security find-generic-password -s TildeUpdateKey -w
#
# RELEASE_NOTES=<file> uses that file as the release's notes, when this run
# makes the release.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

fail() {
  echo "windows-release: $*" >&2
  exit 1
}

MODE="${1:-}"
case "$MODE" in
  "" | --check | --no-upload) ;;
  *) fail "unknown option $MODE. Use --check or --no-upload." ;;
esac

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) ;;
  *) fail "run this on Windows, in Git Bash. On a Mac, use mac-release.sh." ;;
esac

UPDATE_KEY_FILE="${UPDATE_KEY_FILE:-$HOME/.tauri/tilde-update.key}"
[ -f "$UPDATE_KEY_FILE" ] || fail "no update key at $UPDATE_KEY_FILE. Copy it from the Mac (see the top of this script)."

if [ "$MODE" != --no-upload ]; then
  gh auth status >/dev/null 2>&1 || fail "the GitHub command line isn't signed in. Run: gh auth login"
  if ! git diff --quiet || ! git diff --cached --quiet; then
    fail "there are uncommitted changes. Commit and push them first, so the release matches what is built."
  fi
  [ "$(git branch --show-current)" = main ] || fail "not on main."
  git fetch -q origin main
  [ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] \
    || fail "main here and on GitHub differ. Pull or push first, so the release matches what is built."
fi

if [ "$MODE" = --check ]; then
  echo "windows-release: ready."
  exit 0
fi

UPDATE_CREDENTIAL="${UPDATE_CREDENTIAL:-TildeUpdateKey}"
credential() {
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$ROOT/scripts/windows-credential.ps1")" "$@"
}

TAURI_SIGNING_PRIVATE_KEY="$(cat "$UPDATE_KEY_FILE")"
export TAURI_SIGNING_PRIVATE_KEY

# Whether the password opens the key: signs a scrap file with it, which takes
# a second, rather than finding out at the end of the build.
password_works() {
  local scrap
  scrap="$(mktemp)"
  echo tilde > "$scrap"
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$1" npx --no-install tauri signer sign "$(cygpath -w "$scrap")" >/dev/null 2>&1
  local works=$?
  rm -f "$scrap" "$scrap.sig"
  return $works
}

# What was pasted, without what a paste can add: the terminal's paste markers
# (ESC[200~ and ESC[201~), line breaks and spaces around it.
cleaned() {
  local text="$1"
  text="${text//$'\e[200~'/}"
  text="${text//$'\e[201~'/}"
  text="${text//$'\r'/}"
  text="${text//$'\n'/}"
  text="${text#"${text%%[![:space:]]*}"}"
  text="${text%"${text##*[![:space:]]}"}"
  printf '%s' "$text"
}

if [ -n "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD+set}" ]; then
  password_works "$TAURI_SIGNING_PRIVATE_KEY_PASSWORD" \
    || fail "TAURI_SIGNING_PRIVATE_KEY_PASSWORD doesn't open the update key."
elif TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(credential get "$UPDATE_CREDENTIAL")"; then
  password_works "$TAURI_SIGNING_PRIVATE_KEY_PASSWORD" \
    || fail "the password saved as $UPDATE_CREDENTIAL doesn't open the update key. Forget it and run this again to type it: powershell -File scripts/windows-credential.ps1 delete $UPDATE_CREDENTIAL"
  echo "windows-release: using the update key password saved as $UPDATE_CREDENTIAL in Credential Manager."
else
  # On the Mac: security find-generic-password -s TildeUpdateKey -w | pbcopy
  for try in 1 2 3; do
    read -rsp "Update key password (pasting works; nothing shows): " typed
    echo
    typed="$(cleaned "$typed")"
    if password_works "$typed"; then
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$typed"
      break
    fi
    echo "windows-release: that doesn't open the update key (${#typed} characters read; on the Mac, this counts the real one: security find-generic-password -s $UPDATE_CREDENTIAL -w | tr -d '\n' | wc -c)." >&2
    [ "$try" = 3 ] && fail "no working password after 3 tries."
  done
  unset typed
  if printf '%s' "$TAURI_SIGNING_PRIVATE_KEY_PASSWORD" | credential set "$UPDATE_CREDENTIAL"; then
    echo "windows-release: saved the update key password as $UPDATE_CREDENTIAL in Credential Manager for next time."
  else
    echo "windows-release: couldn't save the password in Credential Manager; it will be asked for next time." >&2
  fi
fi
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD

VERSION="$(node -p "require('./src-tauri/tauri.conf.json').version")"
NAME="$(node -p "require('./src-tauri/tauri.conf.json').productName")"
TAG="v${VERSION}"
BUNDLE="$ROOT/src-tauri/target/release/bundle"

# The update signature is made only here, so everyday builds need no update
# key. Given as a file: JSON on the command line doesn't survive npm on Windows.
EXTRA="$(mktemp --suffix=.json)"
trap 'rm -f "$EXTRA"' EXIT
echo '{"bundle":{"createUpdaterArtifacts":true}}' > "$EXTRA"
npm run tauri build -- --bundles nsis --config "$(cygpath -w "$EXTRA")"

SETUP="$BUNDLE/nsis/${NAME}_${VERSION}_x64-setup.exe"
[ -f "$SETUP" ] && [ -f "$SETUP.sig" ] || fail "the build didn't make $SETUP and its .sig."

OUT="$BUNDLE/upload"
rm -rf "$OUT"
mkdir -p "$OUT"
cp "$SETUP" "$OUT/"
INSTALLER="$OUT/$(basename "$SETUP")"
# The same installer without the version, so the website can link to the
# newest one (releases/latest/download/<name>).
LATEST_SETUP="$OUT/${NAME}_x64-setup.exe"
cp "$SETUP" "$LATEST_SETUP"

NOTES="Mac (Apple Silicon) and Windows (x64).

On Windows the installer isn't code signed yet, so Windows may say \"Windows protected your PC\". Pick More info, then Run anyway."
if [ -n "${RELEASE_NOTES:-}" ]; then
  NOTES="$(cat "$RELEASE_NOTES")"
fi

if [ "$MODE" = --no-upload ]; then
  node scripts/latest-json.mjs "$OUT/latest.json" "$VERSION" "$NOTES" windows-x86_64 "$SETUP.sig" \
    "https://github.com/example/example/releases/download/$TAG/$(basename "$INSTALLER")"
  echo "Built $NAME $VERSION for Windows in $OUT (nothing uploaded)."
  exit 0
fi

REPO="$(gh repo view --json nameWithOwner -q .nameWithOwner)"
COMMIT="$(git rev-parse HEAD)"
URL="https://github.com/$REPO/releases/download/$TAG/$(basename "$INSTALLER")"

if gh release view "$TAG" >/dev/null 2>&1; then
  gh release download "$TAG" -p latest.json -O "$OUT/latest.current.json" 2>/dev/null || true
  node scripts/latest-json.mjs "$OUT/latest.json" "$VERSION" "$NOTES" windows-x86_64 "$SETUP.sig" "$URL" "$OUT/latest.current.json"
  gh release upload "$TAG" "$INSTALLER" "$LATEST_SETUP" "$OUT/latest.json" --clobber
else
  node scripts/latest-json.mjs "$OUT/latest.json" "$VERSION" "$NOTES" windows-x86_64 "$SETUP.sig" "$URL"
  gh release create "$TAG" "$INSTALLER" "$LATEST_SETUP" "$OUT/latest.json" --target "$COMMIT" --title "$NAME $VERSION" --notes "$NOTES"
fi
echo "Released $NAME $VERSION for Windows: $(gh release view "$TAG" --json url -q .url)"
