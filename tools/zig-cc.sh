#!/bin/sh
# A C compiler (for cc-rs) and linker (for Cargo) backed by `zig cc`.
# Drops `--target=<rust triple>`, which cc-rs passes and Zig doesn't parse,
# and maps it to Zig's `-target` (or falls back to MLN_ZIG_CC_TARGET when
# invoked as a Cargo linker without `--target=`). For x86_64-freebsd, also
# passes the FreeBSD base libraries from MLN_FREEBSD_SYSROOT that Zig lacks
# (such as libkvm).
set -eu

target="${MLN_ZIG_CC_TARGET:-}"
for arg; do
    shift
    case "$arg" in
        --target=x86_64-unknown-freebsd) target=x86_64-freebsd ;;
        --target=wasm32-unknown-unknown) target=wasm32-freestanding ;;
        --target=i686-unknown-linux-gnu) target=x86-linux-gnu ;;
        --target=*) ;;
        *) set -- "$@" "$arg" ;;
    esac
done

case "$target" in
    x86_64-freebsd)
        : "${MLN_FREEBSD_SYSROOT:?MLN_FREEBSD_SYSROOT must be set for x86_64-freebsd}"
        exec zig cc -target x86_64-freebsd \
            -L "$MLN_FREEBSD_SYSROOT/usr/lib" -L "$MLN_FREEBSD_SYSROOT/lib" "$@"
        ;;
    "")
        exec zig cc "$@"
        ;;
    *)
        exec zig cc -target "$target" "$@"
        ;;
esac
