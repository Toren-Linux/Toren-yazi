#!/bin/bash
# Merge upstream Yazi into the checked-out commit and write the result to a git
# bundle. Pushes nothing. Fails, for a person to look at, when a conflict cannot
# be settled or the merge would change Toren's own files.
#
# Usage: scripts/merge-upstream.sh BUNDLE
# Sets merged=true or merged=false in $GITHUB_OUTPUT.
set -euo pipefail

bundle=$1
url=${UPSTREAM_URL:-https://github.com/sxyazi/yazi.git}
out=${GITHUB_OUTPUT:-/dev/null}
base=$(git rev-parse HEAD)

git config user.name "github-actions[bot]"
git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
git fetch --no-tags "$url" main
upstream=$(git rev-parse FETCH_HEAD)

if git merge-base --is-ancestor "$upstream" "$base"; then
	echo "Already up to date with upstream Yazi."
	echo "merged=false" >> "$out"
	exit 0
fi

git merge --no-ff --no-commit -X ours -m "Merge upstream Yazi ${upstream:0:8}" "$upstream" || true
git rev-parse -q --verify MERGE_HEAD > /dev/null || { echo "The merge did not start." >&2; exit 1; }

# Upstream's workflows do not apply here, and the job may not push changes to them.
git rm -rqf --cached .github
rm -rf .github
git checkout "$base" -- .github

if [ -n "$(git diff --name-only --diff-filter=U)" ]; then
	echo "These files conflict and need a person:" >&2
	git diff --name-only --diff-filter=U >&2
	exit 1
fi

# Both sides change Cargo.lock; let cargo complete it from the merged manifests.
cargo metadata --format-version 1 > /dev/null
git add Cargo.lock

if ! git diff --cached --quiet "$base" -- .github yazi-gui scripts/merge-upstream.sh; then
	echo "Upstream would change Toren's own files; not merging." >&2
	exit 1
fi

git commit -q --no-edit
git branch -f upstream-merge HEAD
git bundle create "$bundle" "$base..upstream-merge"
echo "Merged upstream ${upstream:0:8}: $(git rev-list --count "$base..HEAD") commits."
echo "merged=true" >> "$out"
