# Logitech webcams

Notes for the `logitech` backend. USB vendor `046d`.

## Our C920 (046d:082d)

Seen on 2026-12-24 with `lsusb -v` and `v4l2-ctl`, `bcdDevice` 0.11, kernel
6.18.68.

- UVC 1.0. Formats: YUYV, H.264 and MJPEG, from 160x90 up to 2304x1536.
- Standard controls: brightness, contrast, saturation, gain, sharpness (all
  0-255), white balance (auto, 2000-6500 K), power line frequency, backlight
  compensation, auto exposure (manual or aperture priority), exposure time
  (3-2047), dynamic framerate, pan and tilt (±10°, digital), focus (0-250 in
  steps of 5) with continuous autofocus, zoom (100-500).
- Six extension units:

  | Unit | GUID | Controls |
  |---|---|---|
  | 6 | `23e49ed0-1178-4f31-ae52-d2fb8a8d3b48` | 10 |
  | 8 | `69678ee4-410f-40db-a850-7420d7d8240e` | 7 |
  | 9 | `1f5d4ca9-de11-4487-840d-50933c8ec8d1` | 17 |
  | 10 | `49e40215-f434-47fe-b158-0e885023e51b` | 7 |
  | 11 | `ffe52d21-8030-4e2c-82d9-f587d00540bd` | 2 |
  | 12 | `a29e7641-de04-47e3-8b2b-f4341aff003b` | 11 |

  Which GUID is which (motor control, peripheral control with the LED, user
  hardware control, the H.264 encoder) is still to be matched against the
  kernel's `uvc_ctrl.c` and libwebcam's `logitech.xml`. None of their
  controls show up through V4L2 on 6.18.

## Extension unit controls

The old way to reach these was `uvcdynctrl`, which maps XU controls to V4L2
controls with the `UVCIOC_CTRL_MAP` ioctl (root only) from an XML file. A 2026
kernel patch series by Ricardo Ribalda moves those mappings into `uvcvideo`
itself, so newer kernels may show some of these as ordinary V4L2 controls.
The backend should use the V4L2 control when it exists and fall back to
`UVCIOC_CTRL_QUERY` when it doesn't.

From that series: pan and tilt on the motor control GUID, selector 1 (pan in
bits 0-15, tilt in 16-31, in 1/64°); focus on the motor control GUID over 256
steps (0 infinity, 255 macro); LED mode on the peripheral GUID, selector 9
(off, on, blink, auto).

## What the vendor apps offer

Logitech Capture (Windows and macOS, read from its product page on
2026-12-24) is almost all host software:

- Up to two webcams or a screen or window as sources, six scene layouts
  (picture in picture, side by side), 9:16 vertical recording.
- Text overlays, filters, transitions, borders, chroma key.
- Camera settings: field of view, aspect ratio, resolution, white balance,
  autofocus, frame rate; six saved profiles.
- Recording, and acting as a camera source for OBS and XSplit (Windows only).
- Supports the C920, C920s, C922, C922x, C930e, StreamCam, Brio 4K and Brio
  Stream.

Not checked yet: Logi Tune and G HUB, which cover newer cameras (Brio 500
series, MX Brio) with RightSight auto framing, RightLight, HDR and Show Mode.
Find out which of those are done in the camera and which in the app.

## Sources

- Logitech Capture: https://www.logitech.com/en-us/software/capture.html
- uvcvideo mappings patch series:
  https://lkml.iu.edu/hypermail/linux/kernel/2511.2/02196.html
- Kernel UVC driver docs:
  https://docs.kernel.org/userspace-api/media/drivers/uvcvideo.html
