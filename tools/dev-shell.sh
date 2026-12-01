# shellcheck shell=bash
# Sourced by the tasks in .config/mise/tasks/ that build or run native code. On
# NixOS, that code builds and runs inside flake.nix's dev shell, which has the C
# toolchain and the libraries it loads (the Vulkan loader, Wayland, X11, ...);
# elsewhere (macOS, CI) the system's libraries are the environment.
#
# `dev_shell <command>...` runs the command in the dev shell on NixOS and as
# is elsewhere. The shell comes from a copy of the flake in .nix-shell:
# `nix develop` on the repository copies its tracked files into the store
# again after every change to one.

if [[ -e /etc/NIXOS ]]; then
    mkdir -p .nix-shell
    for file in flake.nix flake.lock; do
        cmp -s "$file" ".nix-shell/$file" || cp "$file" ".nix-shell/$file"
    done
    # Absolute, since a task may call dev_shell from another directory.
    dev_shell_flake="path:$PWD/.nix-shell"
    dev_shell() {
        nix develop "$dev_shell_flake" --command "$@"
    }
else
    if [[ "$(uname -s)" == Darwin ]]; then
        # Point the Vulkan loader at MoltenVK and its validation layer when
        # installed via the Vulkan SDK or Homebrew (`mise bootstrap packages
        # apply`), unless the caller already configured them.
        if [[ -z "${VK_DRIVER_FILES:-}" ]]; then
            for candidate in \
                "${VULKAN_SDK:-}/share/vulkan/icd.d/MoltenVK_icd.json" \
                /opt/homebrew/opt/molten-vk/etc/vulkan/icd.d/MoltenVK_icd.json \
                /usr/local/opt/molten-vk/etc/vulkan/icd.d/MoltenVK_icd.json; do
                if [[ -f "$candidate" ]]; then
                    export VK_DRIVER_FILES="$candidate"
                    break
                fi
            done
        fi
        if [[ -z "${VK_LAYER_PATH:-}" ]]; then
            if [[ -n "${VULKAN_SDK:-}" && -d "$VULKAN_SDK/share/vulkan/explicit_layer.d" ]]; then
                export VK_LAYER_PATH="$VULKAN_SDK/share/vulkan/explicit_layer.d"
            else
                # Homebrew's validation layer manifest names a bare dylib
                # filename, which dyld cannot find without DYLD_LIBRARY_PATH
                # (stripped across /bin/bash by SIP). Write a copy with the
                # absolute dylib path in the user cache.
                for prefix in /opt/homebrew /usr/local; do
                    manifest="$prefix/share/vulkan/explicit_layer.d/VkLayer_khronos_validation.json"
                    dylib="$prefix/lib/libVkLayer_khronos_validation.dylib"
                    if [[ -f "$manifest" && -f "$dylib" ]]; then
                        layer_dir="${XDG_CACHE_HOME:-$HOME/.cache}/mln-rs/vulkan-layers"
                        mkdir -p "$layer_dir"
                        patched="$layer_dir/VkLayer_khronos_validation.json"
                        tmp_manifest="$(mktemp "$layer_dir/VkLayer_khronos_validation.json.XXXXXX")"
                        sed "s|\"libVkLayer_khronos_validation.dylib\"|\"$dylib\"|" "$manifest" > "$tmp_manifest"
                        if ! cmp -s "$tmp_manifest" "$patched" 2>/dev/null; then
                            mv -f "$tmp_manifest" "$patched"
                        else
                            rm -f "$tmp_manifest"
                        fi
                        export VK_LAYER_PATH="$layer_dir"
                        break
                    fi
                done
            fi
        fi
        # Point mln_gl and CMake at cached ANGLE (`mise deps install angle`)
        # for OpenGL tests and the C ABI suite when present.
        if [[ -z "${MLN_ANGLE_ROOT:-}" ]]; then
            angle_dir="${XDG_CACHE_HOME:-$HOME/.cache}/mln-rs/angle-chromium-7151_rev1"
            if [[ -f "$angle_dir/libEGL.dylib" ]]; then
                export MLN_ANGLE_ROOT="$angle_dir"
            fi
        fi
        if [[ -z "${MLN_EGL_LIBRARY:-}" && -n "${MLN_ANGLE_ROOT:-}" && -f "$MLN_ANGLE_ROOT/libEGL.dylib" ]]; then
            export MLN_EGL_LIBRARY="$MLN_ANGLE_ROOT/libEGL.dylib"
        fi
    fi
    dev_shell() {
        "$@"
    }
fi
