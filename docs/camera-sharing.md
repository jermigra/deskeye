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
sudo apt install linux-headers-$(uname -r) v4l2loopback-dkms v4l-utils ffmpeg
```

Find the physical camera and choose an unused number for the virtual one. These
examples use `/dev/video0` and `/dev/video10`; replace them as needed.

```sh
v4l2-ctl --list-devices
sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Shared Webcam" exclusive_caps=1
```

If the module is already loaded, `modprobe` won't change its settings; use an
existing loopback device. Secure Boot may require additional setup for the module.

## 2. Start sharing

Close apps using the physical camera and check its supported modes:

```sh
v4l2-ctl --device=/dev/video0 --list-formats-ext
```

From the repository root, run the helper with a mode your camera supports.
The defaults are MJPEG (`MJPG` in the mode listing), 1280×720, at 30 FPS:

```sh
bash scripts/share-camera.sh --input /dev/video0 --output /dev/video10
```

Keep that terminal open and select **Shared Webcam** (index `10`) in DeskEye and
your other app. With `exclusive_caps=1`, it may only appear after the relay
starts. Press **Ctrl+C** to stop sharing; the virtual device remains loaded.

The helper checks dependencies, permissions, and that the output is a
`v4l2loopback` device. It never installs packages, changes kernel modules, or
stops apps. Run it as your normal user. It relays video only.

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

Avoid unloading `v4l2loopback` unless you know no other virtual cameras depend on
it; unloading removes every device it created.
