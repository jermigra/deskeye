#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'EOF'
Share a Linux webcam through a temporary v4l2loopback device.

Usage: share-camera.sh [options]

  --input DEVICE         Physical camera (default: /dev/video0)
  --output DEVICE        Virtual camera (default: /dev/video10; must be /dev/videoN)
  --input-format FORMAT  mjpeg or yuyv422 (default: mjpeg)
  --size WIDTHxHEIGHT    Supported camera resolution (default: 1280x720)
  --fps RATE             Positive integer frame rate (default: 30)
  --dry-run              Print the FFmpeg command without checking devices or running it
  -h, --help             Show this help

Choose a mode listed by: v4l2-ctl --device=/dev/video0 --list-formats-ext
Select the virtual camera in BOTH DeskEye and your video-call app.
The script reloads v4l2loopback at startup and unloads it on exit. This removes
all virtual cameras from that module, so it refuses to run if it finds others.
Close camera apps before stopping the relay so the module can unload cleanly.
See docs/camera-sharing.md for setup and troubleshooting.
EOF
}

die() {
    printf 'share-camera: %s\n' "$*" >&2
    exit 1
}

input=/dev/video0
output=/dev/video10
input_format=mjpeg
size=1280x720
fps=30
dry_run=false
module_managed=false
ffmpeg_pid=
loopback_devices=()

while (( $# )); do
    case "$1" in
        --input|--output|--input-format|--size|--fps)
            (( $# >= 2 )) || die "$1 requires a value; use --help for usage."
            [[ -n $2 ]] || die "$1 requires a non-empty value."
            case "$1" in
                --input) input=$2 ;;
                --output) output=$2 ;;
                --input-format) input_format=$2 ;;
                --size) size=$2 ;;
                --fps) fps=$2 ;;
            esac
            shift 2
            ;;
        --dry-run) dry_run=true; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "Unknown option: $1; use --help for usage." ;;
    esac
done

[[ $input_format == mjpeg || $input_format == yuyv422 ]] ||
    die '--input-format must be mjpeg or yuyv422.'
[[ $size =~ ^[1-9][0-9]*x[1-9][0-9]*$ ]] ||
    die '--size must be WIDTHxHEIGHT with positive dimensions.'
[[ $fps =~ ^[1-9][0-9]*$ ]] || die '--fps must be a positive integer.'
[[ $output =~ ^/dev/video[0-9]+$ ]] ||
    die '--output must be a device path such as /dev/video10.'
[[ $input != "$output" && ! $input -ef $output ]] ||
    die 'Input and output must be different devices.'

command=(ffmpeg -hide_banner -nostdin -f v4l2 -input_format "$input_format"
    -framerate "$fps" -video_size "$size" -i "$input" -an)
if [[ $input_format == yuyv422 ]]; then
    command+=(-c:v copy)
else
    command+=(-vf format=yuyv422 -c:v rawvideo)
fi
command+=(-f v4l2 "$output")

if $dry_run; then
    printf '%q ' "${command[@]}"
    printf '\n'
    exit 0
fi

[[ $(uname -s) == Linux ]] || die 'Camera sharing requires Linux.'
for dependency in ffmpeg v4l2-ctl sudo modprobe lsmod fuser chown; do
    command -v "$dependency" >/dev/null 2>&1 ||
        die "Missing $dependency. Install it first; see docs/camera-sharing.md."
done

[[ -c $input && -r $input ]] ||
    die "Input $input must be a readable camera device. Check its path and permissions."

video_number=${output#/dev/video}

sudo -v || die 'Administrator access is needed to manage the v4l2loopback module.'

if sudo fuser -s "$input" >/dev/null 2>&1; then
    die "$input is already in use. Close its apps before starting the relay."
else
    fuser_status=$?
    (( fuser_status == 1 )) || die "Could not check whether $input is in use."
fi

discover_loopback_devices() {
    local devices line device device_info
    loopback_devices=()
    devices=$(sudo v4l2-ctl --list-devices) || return 1
    while IFS= read -r line; do
        if [[ $line =~ ^[[:space:]]+(/dev/video[0-9]+)$ ]]; then
            device=${BASH_REMATCH[1]}
            device_info=$(sudo v4l2-ctl --device="$device" --info) || return 1
            if [[ ${device_info,,} =~ driver[[:space:]]+name[[:space:]]*:[[:space:]]*v4l2[[:space:]]+loopback ]]; then
                loopback_devices+=("$device")
            fi
        fi
    done <<< "$devices"
}

module_loaded=false
if lsmod | awk 'NR > 1 && $1 == "v4l2loopback" { found = 1 } END { exit !found }'; then
    module_loaded=true
fi

if $module_loaded; then
    discover_loopback_devices ||
        die 'Could not list camera devices; refusing to unload v4l2loopback.'

    for device in "${loopback_devices[@]}"; do
        [[ $device == "$output" ]] ||
            die "Found another v4l2loopback device ($device); refusing to remove virtual cameras you may need."
        if sudo fuser -s "$device" >/dev/null 2>&1; then
            die "$device is in use. Close its apps before starting the relay."
        else
            fuser_status=$?
            (( fuser_status == 1 )) || die "Could not check whether $device is in use."
        fi
    done

    sudo modprobe -r v4l2loopback ||
        die 'Could not reload v4l2loopback. Check for other virtual cameras or users.'
fi

if ! sudo modprobe v4l2loopback devices=1 "video_nr=$video_number" \
    card_label="Shared Webcam" exclusive_caps=1; then
    die 'Could not load v4l2loopback. See docs/camera-sharing.md.'
fi
module_managed=true

# shellcheck disable=SC2329 # Called indirectly by the EXIT trap.
cleanup() {
    local exit_status=$?
    local fuser_status
    local cleanup_safe=true
    local other_loopback=false
    trap - EXIT INT TERM

    if [[ -n $ffmpeg_pid ]] && kill -0 "$ffmpeg_pid" 2>/dev/null; then
        kill -TERM "$ffmpeg_pid" 2>/dev/null || true
        wait "$ffmpeg_pid" 2>/dev/null || true
    fi

    if $module_managed; then
        if ! discover_loopback_devices; then
            printf 'share-camera: could not recheck virtual cameras; leaving v4l2loopback loaded.\n' >&2
            exit_status=1
            cleanup_safe=false
        else
            for device in "${loopback_devices[@]}"; do
                if [[ $device != "$output" ]]; then
                    printf 'share-camera: found another v4l2loopback device (%s); leaving the module loaded.\n' "$device" >&2
                    other_loopback=true
                    exit_status=1
                fi
            done
            if $other_loopback; then
                cleanup_safe=false
            fi
        fi

        if ! $cleanup_safe; then
            :
        elif sudo fuser -s "$output" >/dev/null 2>&1; then
            printf 'share-camera: close apps using %s before stopping so v4l2loopback can unload.\n' "$output" >&2
            exit_status=1
        else
            fuser_status=$?
            if (( fuser_status != 1 )); then
                printf 'share-camera: could not check whether %s is in use; leaving the module loaded.\n' "$output" >&2
                exit_status=1
            elif ! sudo modprobe -r v4l2loopback; then
                printf 'share-camera: could not unload v4l2loopback; close all users and unload it manually.\n' >&2
                exit_status=1
            else
                printf 'Unloaded v4l2loopback; virtual camera removed.\n'
            fi
        fi
    fi
    exit "$exit_status"
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

output_info=$(sudo v4l2-ctl --device="$output" --info) ||
    die "Cannot inspect $output after loading v4l2loopback."
[[ ${output_info,,} =~ driver[[:space:]]+name[[:space:]]*:[[:space:]]*v4l2[[:space:]]+loopback ]] ||
    die "Output $output is not a v4l2loopback device. Refusing to write to it."
sudo chown "$UID" "$output" ||
    die "Could not grant your user access to $output."
v4l2-ctl --device="$output" --info >/dev/null ||
    die "Cannot access $output as your user after setting its ownership."

printf 'Sharing %s through %s. Select the virtual camera in both apps.\n' "$input" "$output"
printf 'Keep this terminal open; press Ctrl+C to stop.\n'
"${command[@]}" &
ffmpeg_pid=$!
if wait "$ffmpeg_pid"; then
    ffmpeg_status=0
else
    ffmpeg_status=$?
fi
ffmpeg_pid=
exit "$ffmpeg_status"
