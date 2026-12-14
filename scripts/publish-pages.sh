#!/usr/bin/env bash
# Publish the static web/site to the gh-pages branch, which GitHub Pages serves.
set -euo pipefail
cd "$(dirname "$0")/.."

ROOT=$(pwd)
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"; git -C "$ROOT" worktree prune >/dev/null 2>&1 || true' EXIT

git fetch -q origin gh-pages 2>/dev/null || true
cp -r web/site/. "$STAGE"/

git worktree add -q "$STAGE/wt" gh-pages
cd "$STAGE/wt"
git rm -rq --cached . >/dev/null 2>&1 || true
find . -mindepth 1 -maxdepth 1 ! -name '.git' -exec rm -rf {} +
cp -r "$STAGE"/. .

git add -A
if git diff --cached --quiet; then
  echo "nothing new to publish"
  exit 0
fi
git -c user.name=openhands -c user.email=openhands@all-hands.dev \
  commit -q -m "Publish site to GitHub Pages"
git push -q origin gh-pages
echo "published web/site -> https://Lynxifyy.github.io/Statica-phones-skill/"