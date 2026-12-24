#!/usr/bin/env bash
# For release.yml: wait for the `ci` workflow's run on this commit (its push
# to main) and exit 0 only when it passed. The merge commit on main is not
# the commit the pull request's CI saw, so a release waits for its own, which
# ends at once when the files are the ones it saw (scripts/ci-tested.sh).
#
#   GH_TOKEN=... GITHUB_REPOSITORY=owner/repo bash scripts/wait-ci.sh SHA
set -euo pipefail
sha="${1:?the commit}"
repo="${GITHUB_REPOSITORY:?owner/repo}"
deadline=$((SECONDS + ${WAIT_CI_MINUTES:-110} * 60))
while :; do
  # The newest run of ci.yml for this commit; a re-run keeps its id and
  # reports its latest attempt.
  read -r status conclusion url < <(
    gh api "repos/${repo}/actions/workflows/ci.yml/runs?head_sha=${sha}&event=push&per_page=1" \
      --jq '(.workflow_runs[0] // {}) | "\(.status) \(.conclusion) \(.html_url)"'
  )
  if [ "$status" = completed ]; then
    if [ "$conclusion" = success ]; then
      echo "CI passed on ${sha}: ${url}"
      exit 0
    fi
    echo "CI ended ${conclusion} on ${sha}: ${url}" >&2
    echo "Fix it, or re-run it, then run this workflow again on main." >&2
    exit 1
  fi
  if [ "$SECONDS" -ge "$deadline" ]; then
    echo "CI on ${sha} did not end in time (${status}): ${url}" >&2
    exit 1
  fi
  echo "CI on ${sha}: ${status}; waiting"
  sleep 60
done
