#!/usr/bin/env bash
# Ships a new version in one go: sets the version, merges that through a pull
# request, then builds and publishes it for this machine's platform with
# mac-release.sh or windows-release.sh. Run the other one on the other platform
# afterwards; each adds its half to the same release.
# Run it from the main folder, on main, with nothing unpushed.
#
#   ./scripts/release.sh <patch|minor|major|x.y.z>
#
# RELEASE_NOTES=<file> is passed on as the release's notes.
#
# Should the build fail after the merge, the new version is already on main:
# fix what failed and run that platform's script to ship it.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

[ -n "${1:-}" ] || { echo "usage: ./scripts/release.sh <patch|minor|major|x.y.z>" >&2; exit 2; }

case "$(uname -s)" in
  Darwin) SHIP=./scripts/mac-release.sh OTHER="./scripts/windows-release.sh on Windows" ;;
  MINGW* | MSYS* | CYGWIN*) SHIP=./scripts/windows-release.sh OTHER="./scripts/mac-release.sh on a Mac" ;;
  *) echo "release: run this on a Mac or on Windows (Git Bash)." >&2; exit 1 ;;
esac

# Everything the build needs is checked before anything changes.
"$SHIP" --check

VERSION="$(node scripts/set-version.mjs "$1")"
BRANCH="release/v$VERSION"
git switch -c "$BRANCH"
git commit -qam "Set the version to $VERSION"
git push -qu origin "$BRANCH"
gh pr create --base main --head "$BRANCH" --title "Release $VERSION" --body "Sets the version to $VERSION."
gh pr merge "$BRANCH" --merge --delete-branch
git switch -q main
git pull -q --ff-only origin main
git branch -D "$BRANCH" 2>/dev/null || true

"$SHIP"
echo "Now pull main and run $OTHER to add the other half."
