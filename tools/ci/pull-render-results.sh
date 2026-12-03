#!/usr/bin/env bash
# Copies the render suite's results from the Android or OpenHarmony device that
# CI's target job tested on into target/<test target>/tmp/render_tests, where
# the other targets' results already are: iOS's simulator and FreeBSD's virtual
# machine write to the checkout. `json` copies only each run's results JSON,
# which the PR summary reads (tools/ci/pr_comment/), and `all` the whole
# directory, with each test's images.
#
# Usage: pull-render-results.sh <android|ohos> <test target> <json|all>
set -euo pipefail

platform=$1
test_target=$2
what=$3

# render_test::test_output_dir on a device whose tests run from a copy of
# their package.
remote=/data/local/tmp/mln-test-output/render_tests
local_dir=target/$test_target/tmp/render_tests
mkdir -p "$local_dir"

case $platform in
    android)
        serial=$(devices-cli get android --api "${MLN_ANDROID_DEVICE_API:-36}" --abi x86_64)
        adb="${ANDROID_HOME:?ANDROID_HOME must point at an Android SDK}/platform-tools/adb"
        list() { "$adb" -s "$serial" shell "ls $remote/*.json" 2> /dev/null | tr -d '\r'; }
        pull() { "$adb" -s "$serial" pull "$1" "$2"; }
        ;;
    ohos)
        device=$(devices-cli get ohos)
        list() { hdc -t "$device" shell "ls $remote/*.json" 2> /dev/null | tr -d '\r'; }
        pull() { hdc -t "$device" file recv "$1" "$2"; }
        ;;
    *)
        echo "No device to pull render results from for $platform." >&2
        exit 2
        ;;
esac

if [[ $what == json ]]; then
    while IFS= read -r file; do
        [[ $file == "$remote"/*.json ]] || continue
        pull "$file" "$local_dir/"
    done < <(list)
else
    pull "$remote" "$(dirname "$local_dir")"
fi
