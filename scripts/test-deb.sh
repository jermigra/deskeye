#!/usr/bin/env bash
# Run as root inside a fresh Ubuntu 24.04 environment, not a development host.
set -euo pipefail

package=$(realpath -- "${1:?usage: test-deb.sh PACKAGE.deb EXPECTED_VERSION}")
expected_version=${2:?usage: test-deb.sh PACKAGE.deb EXPECTED_VERSION}
# shellcheck source=/dev/null
source /etc/os-release
if [[ $ID != ubuntu || $VERSION_ID != 24.04 || $(dpkg --print-architecture) != amd64 ]]; then
    echo 'Package installation must be tested on Ubuntu 24.04 amd64.' >&2
    exit 1
fi
if [[ $EUID != 0 ]]; then
    echo 'Run this script as root inside a fresh container.' >&2
    exit 1
fi
for tool in cargo rustc nix clang gcc; do
    if command -v "$tool"; then
        echo "Unexpected development tool in the clean environment: $tool" >&2
        exit 1
    fi
done

package_name=$(dpkg-deb --field "$package" Package)
test "$(dpkg-deb --field "$package" Architecture)" = amd64
package_version=$(dpkg-deb --field "$package" Version)
case "$package_version" in
    "$expected_version"|"$expected_version"-*) ;;
    *)
        echo "Package version $package_version does not match Cargo version $expected_version." >&2
        exit 1
        ;;
esac
case "$package_name" in
    deskeye)
        variant=terminal
        other_package=deskeye-desktop
        doc_dir=deskeye
        ;;
    deskeye-desktop)
        variant=desktop
        other_package=deskeye
        doc_dir=deskeye-desktop
        ;;
    *)
        echo "Unexpected package name: $package_name" >&2
        exit 1
        ;;
esac

conflicts=$(dpkg-deb --field "$package" Conflicts)
replaces=$(dpkg-deb --field "$package" Replaces)
if [[ $conflicts != *"$other_package"* || $replaces != *"$other_package"* ]]; then
    echo "$package_name must replace and conflict with $other_package." >&2
    exit 1
fi

contents=$(dpkg-deb --contents "$package")
for path in \
    ./usr/bin/deskeye \
    "./usr/share/doc/$doc_dir/README.md" \
    "./usr/share/doc/$doc_dir/docs/reference.md" \
    "./usr/share/doc/$doc_dir/docs/camera-sharing.md"; do
    if ! grep -Fq "$path" <<< "$contents"; then
        echo "Missing package asset: $path" >&2
        exit 1
    fi
done

depends=$(dpkg-deb --field "$package" Depends)
for library in libc6 libstdc++6 libopencv-core406t64 libopencv-dnn406t64 libopencv-imgproc406t64 libopencv-video406t64 libopencv-videoio406t64; do
    if [[ $depends != *"$library ("* ]]; then
        echo "Missing generated runtime dependency: $library" >&2
        exit 1
    fi
done

if [[ $variant == desktop ]]; then
    for path in \
        ./usr/share/applications/io.github.jermigra.DeskEye.desktop \
        ./usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye.svg \
        ./usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye-sitting.svg \
        ./usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye-standing.svg \
        ./usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye-sitting-away.svg \
        ./usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye-standing-away.svg \
        ./usr/share/icons/hicolor/128x128/apps/io.github.jermigra.DeskEye.png; do
        if ! grep -Fq "$path" <<< "$contents"; then
            echo "Missing desktop package asset: $path" >&2
            exit 1
        fi
    done
    for size in 16 22 24 32 48; do
        for suffix in '' -sitting -standing -sitting-away -standing-away; do
            path="./usr/share/icons/hicolor/${size}x${size}/apps/io.github.jermigra.DeskEye${suffix}.png"
            if ! grep -Fq "$path" <<< "$contents"; then
                echo "Missing desktop package icon: $path" >&2
                exit 1
            fi
        done
    done
    if grep -E '/icons/hicolor/.*/io\.github\.jermigra\.DeskEye-(unknown|warning)\.' <<< "$contents"; then
        echo 'Desktop package contains obsolete unknown/warning artwork.' >&2
        exit 1
    fi
    for library in libgtk-4-1 libvte-2.91-gtk4-0; do
        if [[ $depends != *"$library ("* ]]; then
            echo "Missing generated desktop runtime dependency: $library" >&2
            exit 1
        fi
    done
else
    if grep -E '\.desktop$|/icons/hicolor/.+\.(png|svg)$' <<< "$contents"; then
        echo 'Terminal-only package unexpectedly contains desktop launchers or icons.' >&2
        exit 1
    fi
    if [[ $depends == *libgtk-4-1* || $depends == *libvte-2.91-gtk4-0* ]]; then
        echo 'Terminal-only package unexpectedly depends on GTK or VTE.' >&2
        exit 1
    fi
fi

package_root=$(mktemp -d)
trap 'rm -rf -- "$package_root"' EXIT
dpkg-deb --extract "$package" "$package_root"
if [[ $variant == desktop ]]; then
    desktop_entry="$package_root/usr/share/applications/io.github.jermigra.DeskEye.desktop"
    for entry in \
        '[Desktop Entry]' \
        'Type=Application' \
        'Name=DeskEye' \
        'Exec=deskeye' \
        'Icon=io.github.jermigra.DeskEye' \
        'StartupWMClass=io.github.jermigra.DeskEye' \
        'Terminal=false'; do
        if ! grep -Fxq "$entry" "$desktop_entry"; then
            echo "Desktop entry is missing required line: $entry" >&2
            exit 1
        fi
    done
fi

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends "$package"
help_output=$(env -u DISPLAY -u WAYLAND_DISPLAY deskeye --help)
grep -Fq -- '--tui' <<< "$help_output"
grep -Fq -- '--mouse' <<< "$help_output"
printf '%s\n' "$help_output"
app_version=$(env -u DISPLAY -u WAYLAND_DISPLAY deskeye --version)
if [[ $app_version != "deskeye $expected_version" ]]; then
    echo "Application version '$app_version' does not match Cargo version $expected_version." >&2
    exit 1
fi
printf '%s\n' "$app_version"
if [[ $variant == desktop ]]; then
    if headless_error=$(env -u DISPLAY -u WAYLAND_DISPLAY deskeye 2>&1); then
        echo 'Desktop launch unexpectedly succeeded without a display.' >&2
        exit 1
    fi
    grep -Fq -- '--tui' <<< "$headless_error"
fi
test -s "/usr/share/doc/$doc_dir/copyright"
libraries=$(ldd "$package_root/usr/bin/deskeye")
if grep -E 'not found|/nix/store' <<< "$libraries"; then
    echo 'Package has missing libraries or Nix runtime references.' >&2
    exit 1
fi
if ! grep -q 'libopencv_' <<< "$libraries"; then
    echo 'Package binary is not dynamically linked to OpenCV.' >&2
    exit 1
fi
if [[ $variant == desktop ]]; then
    if ! grep -q 'libvte-2.91-gtk4' <<< "$libraries"; then
        echo 'Desktop package binary is not dynamically linked to the embedded terminal.' >&2
        exit 1
    fi
else
    if grep -E 'libgtk-4|libvte-2.91-gtk4' <<< "$libraries"; then
        echo 'Terminal-only package binary unexpectedly links GTK or VTE.' >&2
        exit 1
    fi
fi
dpkg --audit
apt-get purge -y "$package_name"
test ! -e /usr/bin/deskeye
if [[ $variant == desktop ]]; then
    test ! -e /usr/share/applications/io.github.jermigra.DeskEye.desktop
    test ! -e /usr/share/icons/hicolor/scalable/apps/io.github.jermigra.DeskEye.svg
fi
echo "PASS: $package_name package contents, dependencies, headless behavior, and removal"
