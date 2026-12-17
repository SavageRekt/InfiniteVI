#!/usr/bin/env bash
set -euo pipefail
# shellcheck source=linux/common.sh
source "$(dirname -- "${BASH_SOURCE[0]}")/common.sh"

usage() {
    echo 'Usage: bash linux/setup.sh [--check | --install-compiler | --install-icons]'
    echo 'Only --install-compiler downloads files. --install-icons installs Infinite icons & .desktop entries.'
}

install_desktop_icons() {
    local repo_root icon_src hicolor apps_dir sz
    repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
    icon_src="$repo_root/assets/icons"
    [[ -d $icon_src ]] || die "Icon assets not found at $icon_src"
    hicolor="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
    apps_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    mkdir -p -- "$apps_dir"
    for sz in 64 128 256 512; do
        if [[ -f "$icon_src/infinite-${sz}.png" ]]; then
            mkdir -p -- "$hicolor/${sz}x${sz}/apps"
            cp -f -- "$icon_src/infinite-${sz}.png" "$hicolor/${sz}x${sz}/apps/infinite.png"
            cp -f -- "$icon_src/infinite-${sz}.png" "$hicolor/${sz}x${sz}/apps/infinite-launcher.png"
        fi
    done
    cat >"$apps_dir/infinite.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Infinite
Comment=Infinite High-Performance D3D12 Runner
Exec=$repo_root/linux/run.sh
Icon=infinite
Terminal=false
Categories=Game;
StartupWMClass=infinite
EOF
    cat >"$apps_dir/infinite-launcher.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Infinite Launcher
Comment=One-stop launcher and telemetry center for Infinite
Exec=infinite-launcher
Icon=infinite-launcher
Terminal=false
Categories=Game;Utility;
StartupWMClass=infinite-launcher
EOF
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -f -t "$hicolor" >/dev/null 2>&1 || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
    fi
    printf 'Installed Infinite icons into %s and desktop entries into %s\n' "$hicolor" "$apps_dir"
}

[[ $# -le 1 ]] || die 'Pass only one setup option. See --help.'
case ${1:---check} in
    -h|--help) usage; exit 0 ;;
    --install-icons)
        install_desktop_icons
        exit 0 ;;
    # Private, read-only interface for the native launcher. No compiler required.
    --print-layout)
        layout
        printf '%s\0%s\0' "$bin/vodka.exe" "$shaders"
        exit 0 ;;
    --check)
        preflight
        printf 'Runner: %s\nPrefix: %s\nSaves: %s\nCache: %s\n' "$command_path" "$WINEPREFIX" "$data" "$cache"
        if [[ $runner == proton ]]; then printf 'Proton: %s\n' "$PROTONPATH"; fi
        if ! command -v vulkaninfo >/dev/null; then
            echo 'Tip: install vulkan-tools and run vulkaninfo --summary to check your GPU.' >&2
        fi
        echo 'Files and launcher found. Vulkan and game compatibility have not been tested.'
        exit 0 ;;
    --install-compiler) layout ;;
    *) usage >&2; exit 2 ;;
esac

if matches_hash "$compiler" "$compiler_sha"; then
    echo 'The verified shader compiler is already present.'
    exit 0
fi
[[ ! -e $compiler && ! -L $compiler ]] || die "Refusing to replace $compiler. Use a clean VODKA folder."
for tool in curl cabextract sha256sum; do
    command -v "$tool" >/dev/null || die "Install $tool to set up the Microsoft shader compiler."
done

# Microsoft Windows SDK x64 D3DCompiler_47, identified by XiRIseven (#204).
# Verify the cabinet before extraction and the single DLL before publication.
url=https://download.microsoft.com/download/38ab8f6d-3676-4860-ae84-3361308b9d7f/KIT_BUNDLE_WINDOWSSDK_MEDIACREATION/Installers/61d57a7a82309cd161a854a6f4619e52.cab
member=fil3585cb2ea5db13cc0838f8d06b5c9679
temp=$(mktemp -d -- "$bin/.vodka-compiler.XXXXXXXX")
trap 'rm -rf -- "$temp"' EXIT
curl -q --proto '=https' --proto-redir '=https' -fsSL --retry 2 -o "$temp/sdk.cab" "$url"
matches_hash "$temp/sdk.cab" d951f1eefc051643ed28a0ba8bee804097bb9d6e7ee309d5c1be04f8272c0486 ||
    die 'Microsoft SDK cabinet checksum mismatch. Nothing installed.'
cabextract -q -L -F "$member" -d "$temp" "$temp/sdk.cab"
matches_hash "$temp/$member" "$compiler_sha" || die 'Compiler checksum mismatch. Nothing installed.'
# A hard link publishes atomically, without replacing even a dangling symlink.
ln -T -- "$temp/$member" "$compiler" ||
    die 'Cannot publish the compiler. Use a writable Linux filesystem supporting hard links and a clean folder.'
printf 'Verified and installed %s\n' "$compiler"
