#!/usr/bin/env bash
# Uses mocked system tools; needs no camera, kernel module, or root access.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
helper=$root/scripts/share-camera.sh
temp=$(mktemp -d "${TMPDIR:-/tmp}/deskeye-share-camera.XXXXXX")
trap 'rm -rf -- "$temp"' EXIT
mkdir -p "$temp/bin" "$temp/empty-bin"
export SHARE_CAMERA_TEST_FFMPEG_LOG=$temp/ffmpeg-args
export SHARE_CAMERA_TEST_MODPROBE_LOG=$temp/modprobe-args
export SHARE_CAMERA_TEST_CHOWN_LOG=$temp/chown-args

cat > "$temp/bin/uname" <<'EOF'
#!/bin/sh
printf '%s\n' "${SHARE_CAMERA_TEST_OS:-Linux}"
EOF
cat > "$temp/bin/lsmod" <<'EOF'
#!/bin/sh
printf 'Module                  Size  Used by\n'
if [ "${SHARE_CAMERA_TEST_LOADED:-0}" = 1 ]; then
    printf 'v4l2loopback           12345  0\n'
fi
EOF
cat > "$temp/bin/sudo" <<'EOF'
#!/bin/sh
if [ "$1" = -v ]; then
    exit 0
fi
exec "$@"
EOF
cat > "$temp/bin/modprobe" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$SHARE_CAMERA_TEST_MODPROBE_LOG"
exit "${SHARE_CAMERA_TEST_MODPROBE_EXIT:-0}"
EOF
cat > "$temp/bin/chown" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$SHARE_CAMERA_TEST_CHOWN_LOG"
EOF
cat > "$temp/bin/fuser" <<'EOF'
#!/bin/sh
for device do :; done
if [ "$device" = "${SHARE_CAMERA_TEST_BUSY_DEVICE:-}" ]; then
    exit 0
fi
exit 1
EOF
cat > "$temp/bin/v4l2-ctl" <<'EOF'
#!/bin/sh
case "$1" in
    --list-devices)
        if [ "${SHARE_CAMERA_TEST_DEVICES:-none}" = target ]; then
            printf 'Shared Webcam (platform:v4l2loopback-000):\n\t/dev/video10\n'
        elif [ -n "${SHARE_CAMERA_TEST_NEW_OTHER_FILE:-}" ] &&
            [ -e "${SHARE_CAMERA_TEST_NEW_OTHER_FILE:-/nonexistent}" ]; then
            printf 'Shared Webcam (platform:v4l2loopback-000):\n\t/dev/video10\n'
        fi
        if [ "${SHARE_CAMERA_TEST_DEVICES:-none}" = other ]; then
            printf 'Shared Webcam (platform:v4l2loopback-000):\n\t/dev/video10\n'
            printf 'Other Virtual Cam (platform:v4l2loopback-001):\n\t/dev/video11\n'
        elif [ -n "${SHARE_CAMERA_TEST_NEW_OTHER_FILE:-}" ] &&
            [ -e "${SHARE_CAMERA_TEST_NEW_OTHER_FILE:-/nonexistent}" ]; then
            printf 'Other Virtual Cam (platform:v4l2loopback-001):\n\t/dev/video11\n'
        fi
        ;;
    --device=*)
        if [ "${SHARE_CAMERA_TEST_INSPECT_FAILURE:-0}" = 1 ]; then
            exit 1
        fi
        printf 'Driver Info:\n\tDriver name      : %s\n' "${SHARE_CAMERA_TEST_DRIVER:-v4l2 loopback}"
        ;;
    *)
        exit 2
        ;;
esac
EOF
cat > "$temp/bin/ffmpeg" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$SHARE_CAMERA_TEST_FFMPEG_LOG"
if [ -n "${SHARE_CAMERA_TEST_NEW_OTHER_FILE:-}" ]; then
    touch "$SHARE_CAMERA_TEST_NEW_OTHER_FILE"
fi
exit "${SHARE_CAMERA_TEST_EXIT:-0}"
EOF
chmod +x "$temp/bin/"*

run_path=$temp/bin:$PATH
checks=0
run_helper() {
    if result=$(PATH="$run_path" "$BASH" "$helper" "$@" 2>&1); then
        status=0
    else
        status=$?
    fi
}

expect_status() {
    if [[ $status != "$1" ]]; then
        printf 'Expected exit %s, got %s:\n%s\n' "$1" "$status" "$result" >&2
        exit 1
    fi
    checks=$((checks + 1))
}

expect_text() {
    if [[ $result != *"$1"* ]]; then
        printf 'Expected output containing %s:\n%s\n' "$1" "$result" >&2
        exit 1
    fi
    checks=$((checks + 1))
}

expect_args() {
    local actual expected
    actual=$(cat "$SHARE_CAMERA_TEST_FFMPEG_LOG")
    printf -v expected '%s\n' "$@"
    if [[ $actual != "${expected%$'\n'}" ]]; then
        printf 'Unexpected FFmpeg arguments:\n%s\n' "$actual" >&2
        exit 1
    fi
    checks=$((checks + 1))
}

expect_modprobe() {
    local actual expected
    actual=$(cat "$SHARE_CAMERA_TEST_MODPROBE_LOG")
    printf -v expected '%s\n' "$@"
    if [[ $actual != "${expected%$'\n'}" ]]; then
        printf 'Unexpected modprobe calls:\n%s\n' "$actual" >&2
        exit 1
    fi
    checks=$((checks + 1))
}

expect_chown() {
    local actual expected
    actual=$(cat "$SHARE_CAMERA_TEST_CHOWN_LOG")
    printf -v expected '%s\n' "$@"
    if [[ $actual != "${expected%$'\n'}" ]]; then
        printf 'Unexpected chown calls:\n%s\n' "$actual" >&2
        exit 1
    fi
    checks=$((checks + 1))
}

reset_logs() {
    rm -f "$SHARE_CAMERA_TEST_FFMPEG_LOG" "$SHARE_CAMERA_TEST_MODPROBE_LOG" \
        "$SHARE_CAMERA_TEST_CHOWN_LOG"
}

# Help and dry-run need no system tools or privileges.
run_path=$temp/empty-bin
run_helper --dry-run
expect_status 0
expect_text '-input_format mjpeg -framerate 15 -video_size 1280x720 -i /dev/video0'
expect_text '-vf format=yuyv422 -c:v rawvideo -f v4l2 /dev/video10'
[[ ! -e $SHARE_CAMERA_TEST_MODPROBE_LOG ]]
run_path=$temp/bin:$PATH
run_helper --help
expect_status 0
expect_text 'unloads it on exit'
expect_text 'default: 15'
run_helper --dry-run --input '/dev/camera with spaces' --output /dev/video20
expect_status 0
expect_text '/dev/camera\ with\ spaces'
run_helper --dry-run --input-format yuyv422 --size 640x480 --fps 15
expect_status 0
expect_text '-input_format yuyv422 -framerate 15 -video_size 640x480'
expect_text '-c:v copy -f v4l2'

for option in --input --output --input-format --size --fps; do
    run_helper "$option"
    expect_status 1
    expect_text 'requires a value'
    run_helper "$option" ''
    expect_status 1
    expect_text 'requires a non-empty value'
done
run_helper --unknown
expect_status 1
expect_text 'Unknown option'
run_helper --dry-run --input-format h264
expect_status 1
expect_text '--input-format must be'
run_helper --dry-run --output /tmp/video10
expect_status 1
expect_text '--output must be a device path'
for size in 0x480 640x0 640X480 '640x480;exit'; do
    run_helper --dry-run --size "$size"
    expect_status 1
    expect_text '--size must be'
done
for fps in 0 -1 1.5 nope; do
    run_helper --dry-run --fps "$fps"
    expect_status 1
    expect_text '--fps must be'
done
run_helper --dry-run --input /dev/video0 --output /dev/video0
expect_status 1
expect_text 'must be different devices'

export SHARE_CAMERA_TEST_OS=Darwin
run_helper
expect_status 1
expect_text 'requires Linux'
unset SHARE_CAMERA_TEST_OS

# Missing dependencies fail before sudo or any module changes.
cp "$temp/bin/uname" "$temp/empty-bin/"
run_path=$temp/empty-bin
run_helper
expect_status 1
expect_text 'Missing ffmpeg'
cp "$temp/bin/ffmpeg" "$temp/empty-bin/"
run_helper
expect_status 1
expect_text 'Missing v4l2-ctl'
run_path=$temp/bin:$PATH
run_helper --input "$temp/missing-camera" --output /dev/video10
expect_status 1
expect_text 'must be a readable camera device'

# A fresh managed session loads then unloads the module and runs FFmpeg normally.
reset_logs
run_helper --input /dev/null --output /dev/video10
expect_status 0
expect_args -hide_banner -nostdin -f v4l2 -input_format mjpeg \
    -framerate 15 -video_size 1280x720 -i /dev/null -an \
    -vf format=yuyv422 -c:v rawvideo -f v4l2 /dev/video10
expect_modprobe 'v4l2loopback devices=1 video_nr=10 card_label=Shared Webcam exclusive_caps=1' \
    '-r v4l2loopback'
expect_chown "$UID /dev/video10"
expect_text 'Unloaded v4l2loopback'

# A stale, already-loaded module is safely reloaded when only our device exists.
reset_logs
export SHARE_CAMERA_TEST_LOADED=1 SHARE_CAMERA_TEST_DEVICES=target
run_helper --input /dev/null --output /dev/video10 --input-format yuyv422 --size 640x480 --fps 15
expect_status 0
expect_args -hide_banner -nostdin -f v4l2 -input_format yuyv422 \
    -framerate 15 -video_size 640x480 -i /dev/null -an \
    -c:v copy -f v4l2 /dev/video10
expect_modprobe '-r v4l2loopback' \
    'v4l2loopback devices=1 video_nr=10 card_label=Shared Webcam exclusive_caps=1' \
    '-r v4l2loopback'
expect_chown "$UID /dev/video10"
unset SHARE_CAMERA_TEST_LOADED SHARE_CAMERA_TEST_DEVICES

# Never remove another loopback device or a module with an open device.
reset_logs
export SHARE_CAMERA_TEST_LOADED=1 SHARE_CAMERA_TEST_DEVICES=other
run_helper --input /dev/null --output /dev/video10
expect_status 1
expect_text 'Found another v4l2loopback device'
[[ ! -e $SHARE_CAMERA_TEST_MODPROBE_LOG ]]
export SHARE_CAMERA_TEST_DEVICES=target SHARE_CAMERA_TEST_BUSY_DEVICE=/dev/video10
run_helper --input /dev/null --output /dev/video10
expect_status 1
expect_text 'is in use'
[[ ! -e $SHARE_CAMERA_TEST_MODPROBE_LOG ]]
unset SHARE_CAMERA_TEST_LOADED SHARE_CAMERA_TEST_DEVICES SHARE_CAMERA_TEST_BUSY_DEVICE

# Recheck at exit too: don't unload if another virtual camera appeared mid-run.
reset_logs
export SHARE_CAMERA_TEST_NEW_OTHER_FILE=$temp/other-camera-added
run_helper --input /dev/null --output /dev/video10
expect_status 1
expect_text 'found another v4l2loopback device'
expect_modprobe 'v4l2loopback devices=1 video_nr=10 card_label=Shared Webcam exclusive_caps=1'
unset SHARE_CAMERA_TEST_NEW_OTHER_FILE

# The physical camera must also be free before starting.
reset_logs
export SHARE_CAMERA_TEST_BUSY_DEVICE=/dev/null
run_helper --input /dev/null --output /dev/video10
expect_status 1
expect_text '/dev/null is already in use'
[[ ! -e $SHARE_CAMERA_TEST_MODPROBE_LOG ]]
unset SHARE_CAMERA_TEST_BUSY_DEVICE

# Leave the module loaded rather than unloading while a camera app still has it open.
reset_logs
export SHARE_CAMERA_TEST_BUSY_DEVICE=/dev/video10
run_helper --input /dev/null --output /dev/video10
expect_status 1
expect_text 'close apps using /dev/video10'
expect_modprobe 'v4l2loopback devices=1 video_nr=10 card_label=Shared Webcam exclusive_caps=1'
unset SHARE_CAMERA_TEST_BUSY_DEVICE

# A failed FFmpeg process still triggers module cleanup and preserves its status.
reset_logs
export SHARE_CAMERA_TEST_EXIT=7
run_helper --input /dev/null --output /dev/video10
expect_status 7
expect_modprobe 'v4l2loopback devices=1 video_nr=10 card_label=Shared Webcam exclusive_caps=1' \
    '-r v4l2loopback'
unset SHARE_CAMERA_TEST_EXIT

export SHARE_CAMERA_TEST_DRIVER=uvcvideo
reset_logs
run_helper --input /dev/null --output /dev/video10
expect_status 1
expect_text 'not a v4l2loopback device'
expect_modprobe 'v4l2loopback devices=1 video_nr=10 card_label=Shared Webcam exclusive_caps=1' \
    '-r v4l2loopback'
[[ ! -e $SHARE_CAMERA_TEST_CHOWN_LOG ]]
unset SHARE_CAMERA_TEST_DRIVER

printf 'Camera-sharing tests passed (%s assertions).\n' "$checks"
