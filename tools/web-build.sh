# shellcheck shell=bash
# Sourced by the browser builds' tasks (web:build, c-web:build and web:size),
# so that each module is built one way, and the module web:size measures is
# the one the release build ships.
#
# `web_build <checkout> <target dir> <profile> <build> [cargo flag]...` builds
# one of the browser builds for wasm32-unknown-unknown with cargo:
#
# - c-webgpu or c-gl: the C library's browser package for that backend, and
#   the font-face shaper (crates/mln_web_shaper);
# - demo: the browser demo (examples/web) with WebGPU, and the shaper;
# - demo-webgl: the browser demo with WebGL2, for browsers without WebGPU.
#
# A release build is made small: opt-level "s", then wasm-opt when it's bound.
#
# `web_bind <target dir> <profile> <crate> <out dir> [flag]...` makes
# wasm-bindgen's output for a crate's module into the out directory. In a
# release build it then shrinks the module with wasm-opt -Oz, which inlines a
# function with one caller only when it is small. Its default, at any size,
# made the module bigger after brotli and slower to start. The flags go to
# wasm-opt: `--strip-debug` to ship, or `-g` to keep the function names.

web_build() {
    local checkout="$1" target="$2" profile="$3" build="$4" packages
    shift 4
    case "$build" in
        c-webgpu | c-gl)
            packages=(-p mln-rs-c -p mln-rs-web-shaper --no-default-features --features "mln-rs-c/${build#c-}")
            ;;
        demo) packages=(-p mln-rs-web -p mln-rs-web-shaper) ;;
        demo-webgl) packages=(-p mln-rs-web --no-default-features --features webgl) ;;
        *)
            echo "error: unknown browser build $build" >&2
            return 1
            ;;
    esac
    if [[ "$profile" == release ]]; then
        # Fail before the build, not after it.
        command -v wasm-opt > /dev/null ||
            { echo "error: wasm-opt not found: put binaryen's wasm-opt on the PATH (examples/web/README.md)" >&2; return 1; }
        # For these builds only: the wasm32 target has its own directory, so
        # native release builds keep theirs.
        local -x CARGO_PROFILE_RELEASE_OPT_LEVEL=s
    fi
    cargo build --profile "$profile" --target wasm32-unknown-unknown "${packages[@]}" "$@" \
        --manifest-path "$checkout/Cargo.toml" --target-dir "$target"
}

web_bind() {
    local target="$1" profile="$2" crate="$3" out="$4"
    shift 4
    local dir
    dir=$([[ "$profile" == dev ]] && echo debug || echo "$profile")
    wasm-bindgen --target web --out-dir "$out" "$target/wasm32-unknown-unknown/$dir/$crate.wasm"
    if [[ "$profile" == release ]]; then
        if [[ -n "${MLN_WASM_KEEP_NAMES_DIR:-}" ]]; then
            local opt_flags=() stripped=false flag
            for flag in "$@"; do
                if [[ "$flag" == --strip-debug ]]; then
                    opt_flags+=(-g)
                    stripped=true
                else
                    opt_flags+=("$flag")
                fi
            done
            # Keep target_features on pass 1 so pass 2 reads only the module's
            # actual features (avoiding --all-features, which enables
            # experimental encodings such as compact-imports).
            wasm-opt -Oz --converge --one-caller-inline-max-function-size=20 --zero-filled-memory --low-memory-unused \
                --strip-producers "${opt_flags[@]}" "$out/${crate}_bg.wasm" -o "$out/${crate}_bg.wasm"
            mkdir -p "$MLN_WASM_KEEP_NAMES_DIR"
            local named="${crate}_bg.wasm"
            case "$out" in
                */webgl) named="${crate}_webgl_bg.wasm" ;;
                */gl) named="${crate}_gl_bg.wasm" ;;
            esac
            wasm-opt --strip-target-features -g "$out/${crate}_bg.wasm" -o "$MLN_WASM_KEEP_NAMES_DIR/$named"
            if [[ "$stripped" == true ]]; then
                wasm-opt --strip-target-features --strip-debug "$out/${crate}_bg.wasm" -o "$out/${crate}_bg.wasm"
            else
                wasm-opt --strip-target-features -g "$out/${crate}_bg.wasm" -o "$out/${crate}_bg.wasm"
            fi
        else
            wasm-opt -Oz --converge --one-caller-inline-max-function-size=20 --zero-filled-memory --low-memory-unused \
                --strip-producers --strip-target-features "$@" "$out/${crate}_bg.wasm" -o "$out/${crate}_bg.wasm"
        fi
    fi
}
