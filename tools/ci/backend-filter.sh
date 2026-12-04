#!/usr/bin/env bash
# Prints the nextest filterset of the tests that depend on <backend>, as
# MLN_RENDER_BACKEND names it: the render suites, mln-rs-runtime's tests, and
# the backend's own crate. CI's backend jobs (`mise run ci:test
# --backend-only`) and target backend jobs (`mise run ci:target
# --backend-only`) run these.
#
# Usage: backend-filter.sh <backend>
set -euo pipefail

case "${1:-}" in
    gl | gl-desktop) package=mln-rs-gl ;;
    vulkan) package=mln-rs-vulkan ;;
    metal) package=mln-rs-mtl ;;
    d3d12) package=mln-rs-d3d12 ;;
    webgpu) package=mln-rs-webgpu ;;
    *)
        echo "error: unknown backend for --backend-only: ${1:-}" >&2
        exit 1
        ;;
esac
echo "package(mln-rs-render-test) | package(mln-rs-runtime) | package($package) | test(=render_tests)"
