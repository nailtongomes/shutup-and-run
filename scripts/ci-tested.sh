#!/usr/bin/env bash
# For ci.yml on main: has the pull request's run already passed on exactly
# these files? Prints `already=true` or `already=false`, and why on stderr.
#
# True only when all of it holds: the commit is the merge of a pull request;
# the pull request's last commit has the same tree; it already had the commit
# main was on, so its run, which tests the merge with main, tested this tree;
# and its newest run of ci.yml passed. An answer that does not come is a no.
#
#   GH_TOKEN=... GITHUB_REPOSITORY=owner/repo bash scripts/ci-tested.sh SHA
set -uo pipefail
sha="${1:?the commit}"
repo="${GITHUB_REPOSITORY:?owner/repo}"
no() {
  echo "$1: main's own run tests it" >&2
  echo "already=false"
  exit 0
}
ask() { gh api "repos/${repo}/$1" --jq "$2" 2>/dev/null; }

head="$(ask "commits/${sha}/pulls" "map(select(.merge_commit_sha == \"${sha}\"))[0].head.sha // empty")"
[ -n "$head" ] || no "not a pull request's merge"
read -r tree parent < <(ask "git/commits/${sha}" '"\(.tree.sha) \(.parents[0].sha)"')
its_tree="$(ask "git/commits/${head}" '.tree.sha')"
if [ -z "${tree:-}" ] || [ "$tree" != "$its_tree" ]; then
  no "its files are not the pull request's"
fi
[ "$(ask "compare/${parent}...${head}" '.behind_by')" = 0 ] || no "the pull request was behind main"
passed="$(ask "actions/workflows/ci.yml/runs?head_sha=${head}&event=pull_request&per_page=1" \
  '.workflow_runs[0] | "\(.status) \(.conclusion)"')"
[ "$passed" = "completed success" ] || no "the pull request's run says '${passed}'"
echo "the pull request's run on ${head} passed with these files" >&2
echo "already=true"
