#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'EOF'
Share a Linux webcam through an existing v4l2loopback device.

Usage: share-camera.sh [options]

  --input DEVICE         Physical camera (default: /dev/video0)
  --output DEVICE        Virtual camera (default: /dev/video10)
  --input-format FORMAT  mjpeg or yuyv422 (default: mjpeg)
  --size WIDTHxHEIGHT    Supported camera resolution (default: 1280x720)
  --fps RATE             Positive integer frame rate (default: 30)
  --dry-run              Print the FFmpeg command without checking devices or running it
  -h, --help             Show this help

Choose a mode listed by: v4l2-ctl --device=/dev/video0 --list-formats-ext
Select the virtual camera in BOTH DeskEye and your video-call app.
Stop the relay with Ctrl+C. This script never installs packages or loads modules.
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
for dependency in ffmpeg v4l2-ctl; do
    command -v "$dependency" >/dev/null 2>&1 ||
        die "Missing $dependency. Install it first; see docs/camera-sharing.md."
done

[[ -c $input && -r $input ]] ||
    die "Input $input must be a readable camera device. Check its path and permissions."
[[ -c $output && -w $output ]] ||
    die "Output $output must be a writable virtual camera. Set up v4l2loopback first; see docs/camera-sharing.md."

# Refuse physical cameras as outputs, even when the user has write permission.
output_info=$(v4l2-ctl --device="$output" --info) ||
    die "Cannot inspect $output with v4l2-ctl."
[[ $output_info =~ Driver[[:space:]]+name[[:space:]]*:[[:space:]]*v4l2[[:space:]]+loopback ]] ||
    die "Output $output is not a v4l2loopback device. Refusing to write to it."

printf 'Sharing %s through %s. Select the virtual camera in both apps.\n' "$input" "$output"
printf 'Keep this terminal open; press Ctrl+C to stop.\n'
# Replace the shell so signals and the exit status pass directly to FFmpeg.
exec "${command[@]}"
