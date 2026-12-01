#!/usr/bin/env bash
# Run as root inside a fresh Ubuntu 24.04 environment, not a development host.
set -euo pipefail

package=$(realpath -- "${1:?usage: test-deb.sh PACKAGE.deb}")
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

test "$(dpkg-deb --field "$package" Package)" = deskeye
test "$(dpkg-deb --field "$package" Architecture)" = amd64
contents=$(dpkg-deb --contents "$package")
grep -F './usr/share/doc/deskeye/README.md' <<< "$contents"
depends=$(dpkg-deb --field "$package" Depends)
for library in libc6 libstdc++6 libopencv-core406t64 libopencv-dnn406t64 libopencv-imgproc406t64 libopencv-video406t64 libopencv-videoio406t64; do
    if [[ $depends != *"$library ("* ]]; then
        echo "Missing generated runtime dependency: $library" >&2
        exit 1
    fi
done

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends "$package"
deskeye --help
test -s /usr/share/doc/deskeye/copyright
libraries=$(ldd /usr/bin/deskeye)
if grep -E 'not found|/nix/store' <<< "$libraries"; then
    echo 'Package has missing libraries or Nix runtime references.' >&2
    exit 1
fi
dpkg --audit
apt-get purge -y deskeye
test ! -e /usr/bin/deskeye
