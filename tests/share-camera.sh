#!/usr/bin/env bash
# No camera, kernel module, FFmpeg, or elevated privileges required.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
helper=$root/scripts/share-camera.sh
temp=$(mktemp -d "${TMPDIR:-/tmp}/deskeye-share-camera.XXXXXX")
trap 'rm -rf -- "$temp"' EXIT
mkdir -p "$temp/bin" "$temp/empty-bin"
export SHARE_CAMERA_TEST_LOG=$temp/ffmpeg-args

cat > "$temp/bin/uname" <<'EOF'
#!/bin/sh
printf '%s\n' "${SHARE_CAMERA_TEST_OS:-Linux}"
EOF
cat > "$temp/bin/v4l2-ctl" <<'EOF'
#!/bin/sh
if [ "${SHARE_CAMERA_TEST_INSPECT_FAILURE:-0}" = 1 ]; then
    exit 1
fi
printf 'Driver Info:\n\tDriver name      : %s\n' "${SHARE_CAMERA_TEST_DRIVER:-v4l2 loopback}"
EOF
cat > "$temp/bin/ffmpeg" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$SHARE_CAMERA_TEST_LOG"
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
    actual=$(cat "$SHARE_CAMERA_TEST_LOG")
    printf -v expected '%s\n' "$@"
    if [[ $actual != "${expected%$'\n'}" ]]; then
        printf 'Unexpected FFmpeg arguments:\n%s\n' "$actual" >&2
        exit 1
    fi
    checks=$((checks + 1))
}

# Help and previews work even without external dependencies or camera hardware.
run_path=$temp/empty-bin
run_helper --dry-run
expect_status 0
expect_text '-input_format mjpeg -framerate 30 -video_size 1280x720 -i /dev/video0'
expect_text '-vf format=yuyv422 -c:v rawvideo -f v4l2 /dev/video10'
[[ ! -e $SHARE_CAMERA_TEST_LOG ]]
run_path=$temp/bin:$PATH
run_helper --help
expect_status 0
expect_text 'never installs packages or loads modules'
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

# /dev/null and /dev/zero are harmless character devices; the mocked tools never
# read or write them. They exercise real filesystem checks without a webcam.
ln -s /dev/null "$temp/camera-alias"
run_helper --input /dev/null --output "$temp/camera-alias"
expect_status 1
expect_text 'must be different devices'
export SHARE_CAMERA_TEST_OS=Darwin
run_helper
expect_status 1
expect_text 'requires Linux'
unset SHARE_CAMERA_TEST_OS

# Use an isolated PATH to verify dependency errors independently of host tools.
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

run_helper --input "$temp/missing-camera" --output /dev/zero
expect_status 1
expect_text 'must be a readable camera device'
run_helper --input /dev/null --output "$temp/missing-output"
expect_status 1
expect_text 'must be a writable virtual camera'
touch "$temp/regular-file"
run_helper --input /dev/null --output "$temp/regular-file"
expect_status 1
expect_text 'must be a writable virtual camera'
export SHARE_CAMERA_TEST_DRIVER=uvcvideo
run_helper --input /dev/null --output /dev/zero
expect_status 1
expect_text 'not a v4l2loopback device'
unset SHARE_CAMERA_TEST_DRIVER
export SHARE_CAMERA_TEST_INSPECT_FAILURE=1
run_helper --input /dev/null --output /dev/zero
expect_status 1
expect_text 'Cannot inspect'
unset SHARE_CAMERA_TEST_INSPECT_FAILURE
[[ ! -e $SHARE_CAMERA_TEST_LOG ]]

run_helper --input /dev/null --output /dev/zero
expect_status 0
expect_args -hide_banner -nostdin -f v4l2 -input_format mjpeg \
    -framerate 30 -video_size 1280x720 -i /dev/null -an \
    -vf format=yuyv422 -c:v rawvideo -f v4l2 /dev/zero
run_helper --input /dev/null --output /dev/zero \
    --input-format yuyv422 --size 640x480 --fps 15
expect_status 0
expect_args -hide_banner -nostdin -f v4l2 -input_format yuyv422 \
    -framerate 15 -video_size 640x480 -i /dev/null -an \
    -c:v copy -f v4l2 /dev/zero
export SHARE_CAMERA_TEST_EXIT=7
run_helper --input /dev/null --output /dev/zero
expect_status 7

printf 'Camera-sharing tests passed (%s assertions).\n' "$checks"
