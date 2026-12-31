#!/usr/bin/env bash
# Delete every workflow artifact in this repository so old files do not use up
# the GitHub Actions storage quota. Needs GH_TOKEN with "actions: write".
set -euo pipefail

# Collect every ID first: deleting while paging would shift the page offsets
# and skip some artifacts.
ids=$(gh api --paginate "repos/$GITHUB_REPOSITORY/actions/artifacts?per_page=100" \
  --jq '.artifacts[].id')
for id in $ids; do
  gh api -X DELETE "repos/$GITHUB_REPOSITORY/actions/artifacts/$id" >/dev/null
done
