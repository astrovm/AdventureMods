#!/usr/bin/env bash
# Keep one comment on the pull request listing the mutants no test caught
# (what scripts/mutants.sh found), and delete it once every one is caught.
# Usage: scripts/mutants-comment.sh RESULTS [NUMBER_OF_PARTS]
# Needs GH_TOKEN, GITHUB_REPOSITORY, PR and RUN; FORK=true only summarizes.
set -euo pipefail
results=${1:?Usage: scripts/mutants-comment.sh RESULTS [NUMBER_OF_PARTS]}
if (( $# > 1 )); then
    [[ $2 =~ ^[1-9][0-9]*$ ]] || { echo "Invalid part count: $2" >&2; exit 1; }
    combined=$(mktemp -d)
    trap 'rm -rf "$combined"' EXIT
    # Read every expected file before changing the comment. A partial run
    # must never clear a previous report or appear to have caught everything.
    for ((part = 0; part < $2; part++)); do
        for list in caught missed timeout unviable; do
            cat "$results/mutants-changed-code-$part/$list.txt" >>"$combined/$list.txt"
        done
    done
    results=$combined
fi
marker='<!-- mutants -->'
# Sorted by file, then line, the same in every locale, so a cut list always
# keeps the first rows.
lived=$(cat "$results/missed.txt" "$results/timeout.txt" 2>/dev/null |
    LC_ALL=C sort -u | LC_ALL=C sort -s -t: -k1,1 -k2,2n -k3,3n || true)
# No results (nothing to mutate) counts as every mutant caught.
caught=$(grep -c . "$results/caught.txt" 2>/dev/null || true)
caught=${caught:-0}
total=$((caught + $(grep -c . <<<"$lived" || true)))
# A comment holds 65,536 characters. Past 60,000 bytes the list is cut between
# lines, inside its fence, and the full report is where the rest is.
shown=$lived
more=
if (( $(LC_ALL=C wc -c <<<"$lived") > 60000 - 1000 )); then
    shown=$(LC_ALL=C head -c $((60000 - 1000)) <<<"$lived" | sed '$d')
    more="
$(($(grep -c . <<<"$lived") - $(grep -c . <<<"$shown"))) more are not shown here."
fi
body="$marker
**Mutation testing:** $caught of $total changes caught by a test.

\`\`\`
$shown
\`\`\`
$more
Each one is a change to the code no test noticed. Not a blocker: real gaps get their own PR. [Full report]($RUN)"
[[ -z $lived ]] || printf '%s\n' "$body" >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
[[ ${FORK:-false} != true ]] || exit 0
old=$(gh api --paginate "repos/$GITHUB_REPOSITORY/issues/$PR/comments" \
    --jq ".[] | select(.user.login == \"github-actions[bot]\" and (.body | startswith(\"$marker\"))) | .id" | head -n 1)
if [[ -z $lived ]]; then
    if [[ -n $old ]]; then gh api -X DELETE "repos/$GITHUB_REPOSITORY/issues/comments/$old"; fi
elif [[ -n $old ]]; then
    gh api -X PATCH "repos/$GITHUB_REPOSITORY/issues/comments/$old" -f body="$body" >/dev/null
else
    gh api "repos/$GITHUB_REPOSITORY/issues/$PR/comments" -f body="$body" >/dev/null
fi
