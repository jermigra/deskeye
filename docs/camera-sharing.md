# Sharing a webcam on Linux

[Back to the README](../README.md)

Want DeskEye and your video-call app to use the same webcam? The optional
[helper script](../scripts/share-camera.sh) relays a physical camera through a
virtual V4L2 camera using FFmpeg and `v4l2loopback`.

**Both apps must select the virtual camera.** The relay needs exclusive access
to the physical camera, so close apps already using it. Run this on the Linux
host connected to the camera, not inside a dev container.

## 1. Set up the virtual camera

Install FFmpeg, `v4l-utils`, and the `v4l2loopback` kernel module using your
distribution's package manager. On Ubuntu:

```sh
sudo apt update
sudo apt install linux-headers-$(uname -r) v4l2loopback-dkms v4l-utils ffmpeg psmisc
```

Find the physical camera and choose an unused number for the virtual one. The
examples use `/dev/video0` and `/dev/video10`; replace them as needed.

```sh
v4l2-ctl --list-devices
```

The helper loads the module for the selected virtual device. Secure Boot may
require additional setup for the module.

## 2. Start sharing

Close apps using the physical camera and check its supported modes:

```sh
v4l2-ctl --device=/dev/video0 --list-formats-ext
```

From the repository root, run the helper with a mode your camera supports. It
uses MJPEG (`MJPG`), 1280×720, at 30 FPS by default:

```sh
bash scripts/share-camera.sh --input /dev/video0 --output /dev/video10
```

The helper asks for administrator access to reload `v4l2loopback` and assign the
temporary device to your user; FFmpeg still runs unprivileged. Keep the terminal
open and select **Shared Webcam** (index `10`) in DeskEye and your other app.
With `exclusive_caps=1`, it may only appear after the relay starts.

The helper refuses to reload the module if it finds another loopback device or
an app already using the selected camera. Unloading removes every virtual camera
provided by the module, so don't create other loopback devices while the helper
is running. It never installs packages or stops apps. It relays video only.

Before stopping the helper with **Ctrl+C**, close DeskEye and your video-call
app. The helper unloads the module on exit; if an app still has the camera open,
the unload fails and the helper explains how to clean up manually.

### Options and lower CPU usage

```sh
bash scripts/share-camera.sh --help
bash scripts/share-camera.sh --dry-run
```

`--dry-run` prints the command without checking hardware or requiring FFmpeg.

MJPEG input requires decoding and conversion. If your camera supports YUYV
(`YUYV` in the mode listing) at 640×480/30, use raw passthrough to reduce CPU:

```sh
bash scripts/share-camera.sh --input /dev/video0 --output /dev/video10 \
  --input-format yuyv422 --size 640x480 --fps 30
```

This uses less CPU but more USB bandwidth. Choose a mode listed by your camera;
`--input-format`, `--size`, and `--fps` select the format and capture mode.

## Troubleshooting

- **Device busy:** close apps using the physical camera. Use
  `fuser -v /dev/video0 /dev/video10` to find users.
- **Permission denied:** check access to both devices. Use your normal user, not
  root.
- **Virtual camera missing:** confirm the module loaded and start the relay before
  opening the app's camera selector.

If cleanup says the module is still in use, close apps using virtual cameras and
run `sudo modprobe -r v4l2loopback`. This removes every virtual camera provided
by the module; don't run it if other virtual cameras are in use.
