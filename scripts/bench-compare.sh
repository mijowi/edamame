#!/usr/bin/env bash
# Bench a base revision and the current tree in alternation, and report each case's change.
#
#   scripts/bench-compare.sh            # compare against develop (for a pull request)
#   scripts/bench-compare.sh v0.1.6     # compare against any commit, branch or tag
#
# The base is checked out into a temporary worktree and built into target/bench-base, which
# later runs reuse; the first run builds every dependency there.  The current tree
# includes uncommitted changes.  Each case is then timed in rounds: base and tree back to
# back, the order swapped from one pair to the next, so a slowdown partway through the
# run (heat, a background job) lands on both builds alike instead of on whichever ran
# second.  A case whose change after the first rounds is at least the threshold gets more
# rounds, to tell a real change from noise.  A case's change is the median of its
# rounds' tree/base ratios, and the closing summary lists the cases that moved the same way
# in every round, by at least the threshold.  While the cases run, a status line on stderr
# shows the progress, when stderr is a terminal.
#
# Environment:
#   EDAMAME_BENCH_CORE=N       pin the benches to CPU N with taskset (Linux; recommended
#                              on hybrid CPUs)
#   EDAMAME_BENCH_FILTER=RE    criterion filter (default: the end-to-end cases)
#   EDAMAME_BENCH_ROUNDS=N     rounds for every case (default 4, at least 2)
#   EDAMAME_BENCH_EXTRA_ROUNDS=N  further rounds for a case that moved at least the
#                              threshold (default 4; 0 turns the recheck off)
#   EDAMAME_BENCH_THRESHOLD=P  the smallest change, in percent, that counts (default 5;
#                              a ratio, so 5 counts a speedup from -4.8%)
#
# Both builds use the current tree's benches/, so they time the same things: when the
# base's differs, the worktree gets a copy, and the output says so.  Refuses when that copy
# doesn't build against the base, or when the criterion dependency or a [[bench]] entry
# differs.  See docs/dev/performance.md for how to read the results.
# Runs on bash 3.2 (macOS's /bin/bash) and later, and needs git 2.30 or later.

set -euo pipefail

filter=${EDAMAME_BENCH_FILTER:-'^(full_pipeline|visual_cache)'}
core=${EDAMAME_BENCH_CORE:-}
rounds=${EDAMAME_BENCH_ROUNDS:-4}
extra=${EDAMAME_BENCH_EXTRA_ROUNDS:-4}
threshold=${EDAMAME_BENCH_THRESHOLD:-5}
# Each run of one case is much shorter than the harness's own (config() in
# benches/pipeline.rs): the rounds supply the repetition, and short runs keep each
# base/tree pair close together in time.  A slow case runs past this anyway, since
# criterion takes at least 10 samples of at least one iteration each.
warm_up=0.2
measure=0.5

# Before the `cd` below, which would break a relative "$0".
case ${1:-} in
    -h | --help) sed -n '2,/^$/{s/^# \{0,1\}//;p;}' "$0"; exit 0 ;;
esac

cd "$(git rev-parse --show-toplevel)"

# The status line: drawn on stderr in place, and only when stderr is a terminal, so a
# piped or redirected run prints nothing until the summary.
status=false
[[ -t 2 ]] && status=true
clear_status() { if $status; then printf '\r\033[K' >&2; fi; }
die() { clear_status; printf 'error: %s\n' "$*" >&2; exit 1; }
step() { clear_status; printf '\n==> %s\n' "$*"; }
[[ $# -le 1 ]] || die "usage: $0 [REF]"
if ! [[ $rounds =~ ^[0-9]+$ ]] || ((rounds < 2)); then
    die "EDAMAME_BENCH_ROUNDS must be a whole number, 2 or more"
fi
[[ $extra =~ ^[0-9]+$ ]] || die "EDAMAME_BENCH_EXTRA_ROUNDS must be a whole number"
[[ $threshold =~ ^[0-9]+(\.[0-9]+)?$ ]] || die "EDAMAME_BENCH_THRESHOLD must be a non-negative number"

ref=${1:-develop}
commit=$(git rev-parse --verify --quiet "$ref^{commit}") || die "unknown revision: $ref"
short=$(git rev-parse --short "$commit")

git merge-base --is-ancestor "$commit" HEAD ||
    echo "warning: HEAD is not based on $ref ($short); the comparison includes every difference between them, not just this branch's. Rebase first." >&2
# A local branch that is behind its upstream passes the check above, yet would bench
# someone else's changes as this branch's.
if up=$(git rev-parse --verify --quiet "$ref@{upstream}^{commit}") && [[ $up != "$commit" ]] &&
    git merge-base --is-ancestor "$commit" "$up"; then
    echo "warning: $ref is behind its upstream; update it (git fetch, then fast-forward), or pass the upstream ref instead." >&2
fi

# The part of the bench harness that isn't copied onto the base: the `[[bench]]` tables and
# the `criterion` dependency line in Cargo.toml, and the criterion version Cargo.lock
# resolves.  Reads revision $1, or the working tree when $1 is empty.
bench_manifest() {
    local toml lock
    if [[ -n $1 ]]; then
        toml=$(git show "$1:Cargo.toml") && lock=$(git show "$1:Cargo.lock") || return 1
    else
        toml=$(<Cargo.toml) && lock=$(<Cargo.lock) || return 1
    fi
    awk '/^\[/ { on = ($0 == "[[bench]]") } on || /^criterion *=/' <<<"$toml"
    awk '$0 == "name = \"criterion\"" { getline; print }' <<<"$lock"
}

# The rest of the harness, benches/, is copied onto the base below when it differs.
# `-I` ignores hunks whose changed lines are all `//` comments (git 2.30+), so a comment
# edit alone doesn't count; a trailing comment on a code line does.  `git diff` skips
# untracked files, so a new one under benches/ is checked separately.
harness_note=
if ! git diff --quiet -I'^[[:space:]]*//' "$commit" -- benches/ ||
    [[ -n $(git ls-files --others --exclude-standard -- benches/) ]]; then
    harness_note="benches/ differs from $ref, so both builds use the current tree's"
fi
old_manifest=$(bench_manifest "$commit") || die "cannot read Cargo.toml / Cargo.lock at $ref"
[[ $old_manifest == "$(bench_manifest '')" ]] ||
    die "the criterion dependency or a [[bench]] entry differs from $ref; the comparison would be meaningless"

pin=()
where=unpinned
if [[ -n $core ]]; then
    if command -v taskset >/dev/null; then
        pin=(taskset -c "$core")
        where="on core $core"
    else
        echo "warning: taskset not found; benches run unpinned" >&2
    fi
fi

# Build the pipeline bench in the current directory and print its binary's path; $1, if
# given, is added to the error when the build fails.  Running the binary directly, rather
# than through `cargo bench`, keeps cargo's own start-up out of every run and gives both
# builds an exact path.
build_bench() {
    local exe
    cargo bench --bench pipeline --no-run --message-format=json-render-diagnostics \
        >"$logs/build" || die "the bench failed to build in $PWD${1:+; $1}"
    exe=$(grep -F '"kind":["bench"],"crate_types":["bin"],"name":"pipeline"' "$logs/build" |
        sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -n 1)
    [[ -n $exe && -x $exe ]] || die "found no pipeline bench binary in cargo's build output; its JSON format may have changed"
    printf '%s\n' "$exe"
}

# Time case $2 with bench binary $1, and print its median time per iteration in ns.  Each
# run gets an empty criterion directory, so criterion compares it with nothing and the
# only `new/estimates.json` there is this run's.  A sample's time is a mean over its
# iterations, and a slowdown only ever adds time, so the median of the samples is less
# swayed by a slow stretch than their mean.
time_case() {
    local home=$logs/criterion est ns
    rm -rf "$home"
    # `${pin[@]+...}`: bash before 4.4 treats an empty array as unset under `set -u`.
    if ! CRITERION_HOME=$home ${pin[@]+"${pin[@]}"} "$1" --bench --noplot --exact "$2" \
        --warm-up-time "$warm_up" --measurement-time "$measure" </dev/null >"$logs/run" 2>&1; then
        clear_status
        cat "$logs/run" >&2
        die "the bench failed: $2"
    fi
    est=$(find "$home" -path '*/new/estimates.json' | head -n 1)
    [[ -n $est ]] || die "criterion wrote no estimates.json for $2; its output layout may have changed"
    # `"median":{"confidence_interval":{…},"point_estimate":N,…}`, as criterion serializes it.
    ns=$(sed -nE 's/.*"median":\{"confidence_interval":\{[^}]*\},"point_estimate":([0-9.eE+-]+).*/\1/p' "$est")
    [[ -n $ns ]] || die "no median in $est; criterion's estimates format may have changed"
    printf '%s\n' "$ns"
}

# For the summary: a time in ns at a readable unit, and a ratio as a percent change.
awk_lib='
    function dur(ns) {
        if (ns >= 1e9) return sprintf("%.3f s", ns / 1e9)
        if (ns >= 1e6) return sprintf("%.3f ms", ns / 1e6)
        if (ns >= 1e3) return sprintf("%.3f us", ns / 1e3)
        return sprintf("%.0f ns", ns)
    }
    function pct(r) { return sprintf("%+.1f%%", (r - 1) * 100) }
'

# Not the tree's own target directory: Cargo hashes a path package by its place in the
# workspace, not on disk, and judges freshness by mtime.  Sharing one, the tree's older
# files would look already built, and Cargo would hand back the base's binary as the tree's.
base_target=$PWD/target/bench-base
worktree=$(mktemp -d)
logs=$(mktemp -d)
trap 'clear_status; git worktree remove --force "$worktree" 2>/dev/null || true; rm -rf "$worktree" "$logs"' EXIT
step "Checking out $ref ($short) into a temporary worktree"
git worktree add --detach "$worktree" "$commit"
build_hint=
if [[ -n $harness_note ]]; then
    echo "note: $harness_note"
    build_hint="it was built with the current tree's benches/, which may use something $ref doesn't have"
    # Removed first, so a file deleted since the base doesn't stay behind.
    rm -rf "$worktree/benches"
    cp -R benches "$worktree/benches"
fi

# Build both first, so `taskset` confines only the measured runs, not the compile.
step "Building both bench binaries"
base_bin=$(cd "$worktree" && CARGO_TARGET_DIR="$base_target" build_bench "$build_hint")
tree_bin=$(build_bench)

# Into a file first: under `pipefail`, a failing binary piped straight into sed would end
# the script without a word.
"$tree_bin" --bench --list "$filter" </dev/null >"$logs/list" 2>&1 || {
    cat "$logs/list" >&2
    die "the bench binary could not list its cases"
}
sed -n 's/: benchmark$//p' "$logs/list" >"$logs/cases"
cases=$(wc -l <"$logs/cases" | tr -d ' ')
((cases > 0)) || die "no bench case matches the filter: $filter"

# Seconds $1 as "42s" or "3m07s".
fmt_secs() {
    if (($1 < 60)); then printf '%ds' "$1"; else printf '%dm%02ds' $(($1 / 60)) $(($1 % 60)); fi
}

# Redraw the status line for round $1 of $2, case $3 of $4 (named $5), with $6 of the
# phase's $7 case pairs done.  The time left is the phase's average pair time so far times
# the pairs left; until the first rounds end, it can't include the recheck, whose size
# they decide.  Cut to the terminal's width, case name last, so a resize can't wrap it
# onto a second line that `\r` would not reach.
draw_status() {
    $status || return 0
    local cols line left=""
    if (($6 > 0)); then
        left=", ~$(fmt_secs $(((SECONDS - phase_start) * ($7 - $6) / $6))) left"
        if [[ $phase == first ]] && ((extra > 0)); then left="$left + recheck"; fi
    fi
    line="round $1/$2, case $3/$4, $(($6 * 100 / $7))%, $(fmt_secs $((SECONDS - bench_start))) elapsed$left: $5"
    cols=$(stty size 2>/dev/null </dev/tty | cut -d' ' -f2) || true
    [[ $cols =~ ^[0-9]+$ ]] && ((cols >= 20)) || cols=80
    printf '\r\033[K%s' "${line:0:cols-1}" >&2
}

# Time rounds $1 to $2 of every case listed in file $3, both builds per case, back to back.
run_rounds() {
    local round i name order side bin ns n pairs_done=0
    n=$(wc -l <"$3" | tr -d ' ')
    phase_start=$SECONDS
    for ((round = $1; round <= $2; round++)); do
        i=0
        while IFS= read -r name; do
            i=$((i + 1))
            draw_status "$round" "$2" "$i" "$n" "$name" "$pairs_done" $((($2 - $1 + 1) * n))
            # Alternate which build goes first, by round and by case, so neither build
            # systematically runs in the second slot of a pair.
            if (((round + i) % 2)); then order="base tree"; else order="tree base"; fi
            for side in $order; do
                if [[ $side == base ]]; then bin=$base_bin; else bin=$tree_bin; fi
                ns=$(time_case "$bin" "$name")
                printf '%s %s %s %s\n' "$name" "$round" "$side" "$ns" >>"$results"
            done
            pairs_done=$((pairs_done + 1))
        done <"$3"
    done
}

# One line per case, in listing order: its name, its round count, the medians of its base
# and tree times, the median of its rounds' tree/base ratios, and the lowest and highest
# of those ratios.
case_stats() {
    awk '
        function median(a, n,   i, j, v) {
            # Insertion sort: n is the round count, a handful.
            for (i = 2; i <= n; i++) { v = a[i]; for (j = i - 1; j >= 1 && a[j] > v; j--) a[j + 1] = a[j]; a[j + 1] = v }
            return n % 2 ? a[(n + 1) / 2] : (a[n / 2] + a[n / 2 + 1]) / 2
        }
        FNR == NR { order[++cases] = $1; next }
        { t[$1, $2, $3] = $4; if ($2 + 0 > n[$1]) n[$1] = $2 + 0 }
        END {
            for (c = 1; c <= cases; c++) {
                name = order[c]; k = n[name]
                for (r = 1; r <= k; r++) {
                    b[r] = t[name, r, "base"]; tr[r] = t[name, r, "tree"]; q[r] = tr[r] / b[r]
                    if (r == 1 || q[r] < lo) lo = q[r]
                    if (r == 1 || q[r] > hi) hi = q[r]
                }
                print name, k, median(b, k), median(tr, k), median(q, k), lo, hi
            }
        }
    ' "$logs/cases" "$results"
}

step "Benching $ref ($short) and the current tree: $cases cases, $rounds rounds, $where"
results=$logs/results
bench_start=$SECONDS
phase=first
run_rounds 1 "$rounds" "$logs/cases"

if ((extra > 0)); then
    # The first rounds only screen: a case listed in the summary must hold its change
    # through the extra rounds too.
    case_stats | awk -v threshold="$threshold" '
        { screen = 1 + threshold / 100 }
        $5 >= screen || $5 <= 1 / screen { print $1 }
    ' >"$logs/recheck"
    rechecks=$(wc -l <"$logs/recheck" | tr -d ' ')
    if ((rechecks > 0)); then
        step "Rechecking the $rechecks cases that moved at least ${threshold}%: $extra more rounds"
        phase=recheck
        run_rounds $((rounds + 1)) $((rounds + extra)) "$logs/recheck"
    fi
fi

step "Summary"
case_stats | awk -v threshold="$threshold" -v ref="$ref" "$awk_lib"'
    BEGIN {
        limit = 1 + threshold / 100
        printf "%-38s %-6s %-11s %-11s %-8s %s\n", "case", "rounds", "base", "tree", "change", "range over rounds"
    }
    {
        name = $1; mq = $5; lo = $6; hi = $7; cases++
        printf "%-38s %-6s %-11s %-11s %-8s [%s, %s]\n", name, $2, dur($3), dur($4), pct(mq), pct(lo), pct(hi)
        verdict = lo > 1 && mq >= limit ? "regressed" : hi < 1 && mq <= 1 / limit ? "improved" : ""
        if (verdict != "")
            out[++hits] = sprintf("  %-9s  %-38s %s  [%s, %s]", verdict, name, pct(mq), pct(lo), pct(hi))
    }
    END {
        printf "\nThe current tree against %s: %d of %d cases changed\n", ref, hits, cases
        for (i = 1; i <= hits; i++) print out[i]
    }
'

echo
# Repeated here so that pasted results carry it.
if [[ -n $harness_note ]]; then echo "Note: $harness_note."; fi
echo "Times are the median over the rounds of each run's median time per iteration. A case's"
echo "change is the median of its rounds' tree/base ratios, and the range is their lowest and"
echo "highest."
if ((extra > 0)); then
    echo "A case that moved at least ${threshold}% after the first $rounds rounds got $extra more."
fi
speedup=$(awk -v t="$threshold" 'BEGIN { printf "%.1f", 100 - 100 / (1 + t / 100) }')
echo "A case is listed only when every one of its rounds moved it the same way and the change"
echo "is at least ${threshold}% as a ratio (a speedup counts from -${speedup}%). A wide range points to"
echo "noise; re-run the case alone with EDAMAME_BENCH_FILTER='^group/corpus/size\$' to confirm it."
