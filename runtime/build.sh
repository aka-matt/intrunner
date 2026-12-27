#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
rev=e5474ac9121e949be6c1de8c71cf2e58aa5415dc
dir=${JILL_DIR:-$root/target/jillclimb}
profile=${1:-debug}
mkdir -p "target/$profile"
if [[ ! -d "$dir/.git" ]]; then
    git init "$dir"
    git -C "$dir" fetch --depth 1 https://github.com/openai/jillclimb "$rev"
    git -C "$dir" checkout --detach "$rev"
fi
cd "$dir"
test "$(git rev-parse HEAD)" = "$rev"
cp "$root"/runtime/{worker.rs,bridge.js} bin/
git show HEAD:bin/BUILD.bazel > bin/BUILD.bazel
cat "$root/runtime/worker.bazel" >> bin/BUILD.bazel
bazel_cmd=("${BAZEL:-bazel}")
if [[ -n "${BAZEL_ROOT:-}" ]]; then bazel_cmd+=("--output_user_root=$BAZEL_ROOT"); fi
# Limit concurrent upstream downloads independently of compilation jobs.
build_flags=(--jobs="${JOBS:-6}" --http_max_parallel_downloads=3)
if [[ -n "${BAZEL_CACHE_DIR:-}" ]]; then
    build_flags+=("--repository_cache=$BAZEL_CACHE_DIR/bazel-repository"
                  "--disk_cache=$BAZEL_CACHE_DIR/bazel-disk")
fi
"${bazel_cmd[@]}" test "${build_flags[@]}" //tests/suites/host:example
"${bazel_cmd[@]}" build "${build_flags[@]}" //bin:intrunner_worker //:cargo_workspace
install -m 755 bazel-bin/bin/intrunner_worker "$root/target/$profile/"
