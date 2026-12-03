#!/usr/bin/env bash
# Verify the current checkout is ready to tag the version in Cargo.toml.
# Does not create tags, push, or touch signing secrets.
set -euo pipefail

# Tests may set KEEL_TAGGABLE_ROOT to a fixture tree (see test_verify_v06_taggable.py).
root="${KEEL_TAGGABLE_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
cd "$root"

fail=0
ok() { printf 'OK  %s\n' "$1"; }
bad() { printf 'FAIL %s\n' "$1"; fail=1; }

# Cargo.toml is the single source of truth for the version; every other place
# must match it, so a release only has to change the version once.
version_cargo="$(awk '/^\[workspace.package\]/{p=1;next} p&&/^version/{gsub(/"/,"",$3);print $3;exit}' Cargo.toml)"
if [[ -z "$version_cargo" ]]; then
  bad "Cargo.toml has no workspace version"
  echo
  echo "Not taggable yet — fix FAIL lines above."
  exit 1
fi
ok "Cargo.toml workspace version $version_cargo"

version_tauri="$(python3 -c 'import json;print(json.load(open("src-tauri/tauri.conf.json"))["version"])' 2>/dev/null || echo missing)"
if [[ "$version_tauri" == "$version_cargo" ]]; then ok "tauri.conf.json version $version_cargo"; else bad "tauri.conf.json version is '$version_tauri' (want $version_cargo)"; fi

# Prefer grep over ripgrep so CI runners without `rg` still pass.
version_footer="$(grep -n "Keel v$version_cargo" ui/index.html | head -1 || true)"
if [[ -n "$version_footer" ]]; then ok "ui/index.html shows $version_cargo"; else bad "ui/index.html missing 'Keel v$version_cargo'"; fi

if grep -q "default: \"v$version_cargo\"" .github/workflows/release.yml; then
  ok "release.yml default tag v$version_cargo"
else
  bad "release.yml default tag is not v$version_cargo"
fi

if [[ -f "docs/releases/v$version_cargo.md" ]]; then ok "docs/releases/v$version_cargo.md present"; else bad "missing docs/releases/v$version_cargo.md"; fi
if [[ -f .github/workflows/eval-targets-evidence.yml ]]; then ok "eval-targets-evidence workflow present"; else bad "missing eval-targets-evidence workflow"; fi
if [[ -f scripts/publish_eval_targets.py ]]; then ok "publish_eval_targets.py present"; else bad "missing publish_eval_targets.py"; fi

branch="$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
sha="$(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo
echo "checkout: $branch @ $sha"

if [[ "$fail" -ne 0 ]]; then
  echo
  echo "Not taggable yet — fix FAIL lines above."
  exit 1
fi

echo
echo "Version gate passed for v$version_cargo. Next steps:"
echo "  1. Ensure this commit is on origin/main"
echo "  2. git tag v$version_cargo && git push origin v$version_cargo"
echo "     or Actions → Release Desktop Installers (default tag v$version_cargo)"
echo "  3. Actions → Signed macOS candidate on main (needs Apple secrets; see docs/macos-release.md)"
exit 0
