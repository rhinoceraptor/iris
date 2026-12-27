# Insta360 Link cameras

Notes for the `insta360` backend. Nothing here about vendor extension units
(XUs) has been checked on our own camera yet, unless it says so. Other
projects disagree with each other about selector numbers, and the numbers
change between models and firmware versions, so treat every table below as a
lead to check with `GET_INFO` and `GET_LEN` before writing anything.

## Models

USB vendor `2e1a`. Product IDs as reported by open-360-link, whose README and
protocol notes disagree about 4c05; our camera calls itself "Insta360 Link 2C
Pro", so the protocol notes are right about that one.

| PID | Model | Gimbal |
|---|---|---|
| 4c01 | Link (first generation) | 3-axis |
| 4c02 | Link 2 Pro | 2-axis |
| 4c03 | Link 2C | none: digital pan, tilt and zoom |
| 4c04 | Link 2 | 2-axis |
| 4c05 | Link 2C Pro | none: digital pan, tilt and zoom |
| 4c06 | Link 2 Pro (second variant) | 2-axis |

## Our Link 2C Pro (2e1a:4c05)

Seen on 2026-12-24 with `lsusb -v` and `v4l2-ctl`, firmware `bcdDevice` 2.00,
kernel 6.18.68.

- UVC 1.1. Two `/dev/video` nodes: capture, and UVC metadata.
- Formats: MJPEG and H.264 only, no raw YUV. 1280x720, 1280x960, 1920x1080,
  1920x1440 and 3840x2160. So any software effect at 4K means decoding 4K
  MJPEG on the host.
- Extension units, with the same GUIDs as the Link and Link 2:
  - unit 9, `faf1672d-b71b-4793-8c91-7b1c9b7f95f8`
  - unit 10, `e307e649-4618-a3ff-82fc-2d8b5f216773`
  - unit 11, `a8bd5df2-1a98-474e-8dd0-d92672d194fa`

  Each says `bNumControls` 11 but sets all 32 bits of `bmControls`, so the
  descriptor can't tell us which selectors exist. We have to probe each one.
- Standard controls through V4L2: brightness, contrast, saturation (0-100),
  hue (-15 to 15), sharpness, automatic white balance and temperature
  (2000-10000 K), power line frequency, pan (-145° to 145°) and tilt (-90° to
  100°) in arc seconds, focus and continuous autofocus, zoom (100-400). Pan
  and tilt are digital on this model.
- No exposure, gain, ISO or backlight control is exposed through standard UVC.
  Exposure, HDR, AI framing, gestures and the rest are only reachable through
  the XUs.
- `power_line_frequency` reads 3 and reports a default of 3, past its menu's
  last item, 2. In UVC 1.5, 3 means "auto", so the camera is most likely on
  automatic anti-flicker, which uvcvideo doesn't offer in the menu of a UVC
  1.1 camera. Setting 0-2 should work; resetting controls to their defaults
  must not send 3 back through V4L2.
- The configuration also has a USB audio interface (the microphone) and a
  mass storage interface.
- It runs at USB 2.0 speed (480 Mbit/s) on this machine, behind a hub.
- The USB device has no serial number string. The serial number is in unit 9
  selector 12.

### Probe results

`iris probe 2e1a:4c05` on 2026-12-24, firmware 2.00, not streaming. The
driver answered `GET_INFO` and `GET_LEN` for all 32 selectors of all three
units, and nothing went wrong with the camera.

**Unit 9** matches link2ctl's Link 2 table (below) selector for selector,
in length and in GET and SET support, for selectors 1 to 30. So this camera
uses the vendor app's `ControlSelector` numbering, not open-360-link's. The
video mode record (selector 2) is 61 bytes, as csmarshall measured on a Link
2. There are two more selectors: 31 (SET only, 32 bytes) and 32 (10 bytes).

Current values worth knowing, with the meaning from link2ctl where it fits:

| Sel | Value | Reading |
|---|---|---|
| 2 | see below | Video mode record |
| 5 | `0e` | Gesture groups: the mask link2ctl says the firmware allows |
| 7 | `01` | Microphone noise reduction on |
| 18 | `01` | Track speed |
| 19 | `01` | Layout style |
| 25 | `d8 00` | ISO 216 (auto exposure is on, so this is the camera's choice) |
| 29 | `21 00` | Shutter 33 |
| 30 | `02` | Auto exposure |

In the video mode record, bytes 38-39 and 40-41 are both `8e 82` (0x828e,
about half of 65535: the digital crop is centred, as linkctl describes for
the 2C), bytes 50-51 are `64 00` (zoom 100), bytes 52-53 are `3e fe` (-450,
link2ctl's default host pitch for DeskView), and byte 60 is `01`. Byte 0 is
0, where link2ctl's Link 2 reads 0xff with no preset; the 61-byte layout
needs working out before anything writes to it.

**Unit 10**, selector: length, with `g` for GET and `s` for SET:

1: 8 g · 2: 32 gs · 3: 9 s · 4: 11 gs · 5: 129 gs · 6: 1 gs · 7: 8 s ·
8: 8 gs · 9: 1 gs · 10: 1 gs · 11: 2 gs · 12: 2 s · 13: 2 gs · 14: 255 g ·
15: 2 gs · 16: 1 g · 17: 1 gs · 18: 1 gs · 19: 8 gs · 20: 1 gs · 21: 90 gs ·
22: 1 gs · 23: 1 gs · 24: 49 g · 25: 2 gs · 26: 1 gs · 27: 1 gs · 28: 25 gs ·
29: 4 gs · 30: 2 gs · 31: 1 gs · 32: 10 gs

Selector 19 is 8 bytes, which fits linkctl's Link 2C digital crop at 0x13.
Selector 9 is 1 byte, so open-360-link's 8-byte "host PTZ" at 0x09 doesn't
apply to this firmware. Selector 17 is the one link2ctl says reboots the
camera.

**Unit 11**: 1: 1 g · 2: 1 gs · 3: 1 g · 4: 1 gs · 5: 1 s · 6-26: 10 gs each
(21 records of 10 bytes, perhaps preset or tracking slots) · 27: 1 gs ·
28: 127 gs · 29: 66 gs · 30: 62 s · 31: 19 gs · 32: 10 gs

### Exposure, checked by writing

On 2026-12-24, firmware 2.00, with `iris set` (which streams 1280x720 MJPEG
while it writes) and `iris snapshot`, comparing the mean brightness of
frames:

- Unit 9 selector 30, exposure mode: 1 is manual, 2 is auto.
- Selector 25, ISO, little-endian u16. At shutter 100, mean brightness went
  from 39 at ISO 100 up to 183 at ISO 4800. In auto mode it reads the ISO the
  camera chose (384 in a lit room; 6385 with the lens cover on).
- Selector 29, shutter, little-endian u16: the denominator of the exposure
  time. At ISO 800, mean brightness went from 171 at 25 (1/25 s) down to 36
  at 1000. Auto mode reads 33 at 30 fps.
- Selector 9, exposure compensation, little-endian i16 in hundredths of an
  EV, -300 to +300. The camera reports GET_MIN `fc 00` and GET_MAX `04 00`,
  which are wrong: read as a signed byte that looks like -4 to +4, and our
  first test wrote `fc 00` thinking it was -4 (it's +252, +2.5 EV). Working
  out the exposure change from the ISO and shutter auto exposure chose:
  -100, -200, -300 gave -1.0, -2.1, -3.1 EV, and +100, +200, +300 gave +1.2,
  +1.9, +2.8 EV. Every value read back exactly.
- Manual settings stayed after the writing stream closed, and through the
  next stream. Not checked yet: whether they survive unplugging.
- ISO 6400 wasn't tried with the lens uncovered; 4800 was the highest.

### Priority exposure modes, checked by writing

On 2026-12-27, firmware 2.00, while streaming. Selector 30's 1 and 2 are
UVC's `CT_AE_MODE` values for manual and auto, and the firmware follows
UVC for the other two as well. Nobody had documented them for Insta360;
Jack agreed to trying them.

- 4, shutter priority: reads back 4. Set from manual at 1/60 and ISO 800,
  the shutter stayed at 1/60 while ISO rose to about 1100 and brightness
  came back to auto's level. At 1/250 ISO ran to its 6400 ceiling in a
  dim room.
- 8, which UVC calls aperture priority: with a fixed aperture it holds
  the ISO and the camera picks the shutter. At ISO 800 the shutter went to
  1/47-1/50, at 3200 to about 1/110, and at 400 it stopped at 1/30, the
  frame rate.
- In either mode, writes to the held value (shutter in 4, ISO in 8) are
  accepted but ignored. Writing it in manual and then the priority mode
  again works every time, and the camera keeps it. Writing the mode again
  after the value doesn't help.
- Writes sent straight after `VIDIOC_STREAMON`, before the first frame,
  can be lost: a shutter speed written through manual didn't stick, while
  the mode did. After one frame they all took.
- Exposure compensation at -2 EV in ISO priority made no clear difference
  within two seconds. Whether compensation acts in manual or the priority
  modes is still to check, with the room lit.

The camera was left in auto, as found.

### Feature switches (unit 9 selector 27), checked by writing

On 2026-12-24, firmware 2.00, with `iris set` while streaming: selector 27
is the 16-bit little-endian feature bitmask that open-360-link reads and
writes whole on hardware (selector `0x1b`), with its bit numbering. It read
`c4 01` (HDR, keep settings at startup, single tap and auto tracking on).
Checked on hardware:

- Bit 3, mirror: the picture flips left to right, and back.
- Bit 12, vertical flip: the picture turns upside down, and back.
- Bit 2, HDR: with it on, the share of clipped highlights in a 720p frame
  of the same scene fell from 2.2% to 0.9%, in two rounds of off and on.

Each write read back as written, and the switches were left as found.
Bits 5, 10 and 13 change the stream's resolution, and bit 11 puts the
camera to sleep, so iris doesn't offer them.

### Pan, tilt and the digital crop, checked by writing

On 2026-12-25, firmware 2.00:

- The standard `pan_absolute` and `tilt_absolute` controls store and read
  back any value but don't move the picture, at zoom 100 or 200, so iris
  hides them on this model. `zoom_absolute` works.
- Unit 10 selector 19 is the 2C's digital crop ("host PTZ"), as linkctl
  found from the SDK's `SetHostPTZ`: eight bytes, little-endian u16 zoom
  (100 is 1×), u16 x and y of the crop centre (0 to 65535), then a move step
  and a zoom step (we send 20 and 20, as linkctl and the SDK example do).
  `GET_CUR` on it returns nonsense (`00 00 02 03 15 16 05 00`, then zeros),
  so the live crop is read from the video mode record instead: x and y at
  bytes 38-41 and zoom at 50-51, which followed every write.
- Written while streaming at zoom 200: x at 80% moved the picture to the
  right side of the frame and 20% to the left, and y at 20% and 80% to the
  top and bottom. The camera clamps the centre so the crop stays inside the
  frame: 80% read back as 74% (0xbd6f) and 20% as 26% at zoom 200. At zoom
  100 it stays centred.
- Left centred afterwards (x and y read back 0x8000 rather than 0x7fff).

### Gestures and noise reduction, written but not yet confirmed

On 2026-12-24, firmware 2.00: unit 9 selectors 5 (gesture group mask) and 7
(microphone noise reduction) match link2ctl's Link 2 table (one byte, get and
set). They read `0e` and `01` out of the box. Writing 0 to each read back 0
after the stream closed, and writing `0e` and 1 put them back. Whether the
camera actually stops responding to gestures, or changes the microphone, is
not checked yet, so both controls are unverified.

## What the vendor app and SDK offer

Insta360's own SDK documentation (linked below) lists these for the Link
family, which is a fair picture of what Link Controller can do:

- Standard UVC: picture controls, white balance, power line frequency, zoom,
  focus and autofocus, auto exposure, shutter speed.
- Pan and tilt: mechanical on gimbal models, absolute and relative with a
  speed from 1 to 10; "host PTZ" (a digital crop) on the 2C models.
- Video modes: normal, auto composition (tracking), whiteboard, crane shot,
  DeskView, auto framing (several people), smart whiteboard. Composition
  styles (head, half body, full body), tracking speed, a target list of up
  to 10 faces, single or group tracking, tap to track.
- Gestures: a global switch and one each for palm, L and V.
- Image: exposure compensation (-3 to 3 EV, in 0.3 steps), ISO (100-3200),
  colour filters, an exposure curve, fill light.
- Switches: AI zoom, autofocus, HDR, mirror, vertical (9:16), keep settings
  at startup, smart adjustment, privacy mode, low resolution, areas where
  tracking is forbidden.
- Audio: noise reduction; capture modes (near, far, live) on Link 2 and 2C,
  direction modes (standard, wide, focus, music) on the Pro models.
- Device: serial number, temperatures, current stream format, factory reset,
  firmware update (not on Linux in the SDK).

Background blur ("natural bokeh") and the virtual camera run in the desktop
app, not in the camera, according to link2ctl's notes. The app on Windows sets
controls as kernel streaming properties on the XU's GUID, with the property ID
equal to the selector. The macOS app sends the same UVC class requests through
IOKit.

## Extension unit selectors reported by others

### Unit 9 (`faf1672d`)

From link2ctl, measured on a Link 2 (4c04). Names come from the vendor app's
`ControlSelector` enum. schlarpc's firmware teardown of the first Link agrees
on most of these; where they differ, it's noted.

| Sel | Name | Len | Notes |
|---|---|---|---|
| 1 | EXEC_SCRIPT | 4 | |
| 2 | VIDEO_MODE | 56 | AI framing mode and the live pan, tilt, zoom; see below |
| 3 | DEVICE_INFO | 234 | |
| 4 | PTZ_CMD | 262 | |
| 5 | GESTURE_STATUS | 1 | Gesture group enable mask |
| 6 | GESTURE_BIND | 5 | Gesture to action |
| 7 | NOISE_CANCEL | 1 | Microphone noise reduction, 0 or 1 |
| 8 | FIRMWARE_UPGRADE | 102 | **Never write** |
| 9 | EXPOSURE_VALUE | 2 | |
| 10 | TAKE_PICTURE | 129 | |
| 11 | DEVICE_STATUS | 5 | Read only |
| 12 | DEVICE_SN | 32 | Serial number. **Never write** |
| 13 | DEVICE_LICENSE | 129 | **Never write** |
| 14 | DEVICE_PARAM | 1 | Write only |
| 15 | AF_MODE / DOWNLOAD_FILE | 12 | |
| 16 | EXPOSURE_CURVE / UPLOAD_FILE | 255 | |
| 17 | USB_MODE_SWITCH | 1 | **Never write**: 1-3 switch the camera to photo, mass storage or a vendor mode and it leaves `/dev/video*` |
| 18 | TRACK_SPEED | 1 | schlarpc: 19 is track speed on the first Link |
| 19 | LAYOUT_STYLE | 1 | |
| 20 | HEAD_LIST | 97 | Read only |
| 21 | TRACK_TARGET | 16 | |
| 22 | PANTILT_RELATIVE | 4 | |
| 23 | MOBVOI_PUBKEY | 129 | **Never write** |
| 24 | BIAS | 4 | Framing offset x, y |
| 25 | ISO | 2 | schlarpc: pan/tilt speed on the first Link |
| 26 | PANTILT_ABSOLUTE | 8 | Yaw, pitch, roll as int16 in 0.1° |
| 27 | FUNC_ENABLE | 2 | Feature switches, a u16 bitmask: 2 HDR, 3 mirror, 12 flip (checked on our 2C Pro; see above) |
| 28 | VIDEO_RES | 10 | |
| 29 | EXPOSURE_TIME_ABSOLUTE | 2 | Manual shutter |
| 30 | AE_MODE | 1 | 1 manual, 2 auto |

`VIDEO_MODE` on the Link 2: reading gives byte 0 preset index (0xff for none
or while changing mode), bytes 1-37 preset name, then int32 pan, tilt and roll
(0.1°) at 38, 42 and 46, int32 zoom ×100 at 50, and the mode at 54. Writing
takes the mode in byte 0, a geometry blob for whiteboard modes, pan, tilt and
roll (3610 means "don't move"), a host pitch for DeskView, and flags. Modes: 0
normal, 1 auto composition, 2 tracking (reads back as 1), 4 whiteboard, 5
overhead, 6 DeskView, 7 auto framing, 8 smart whiteboard.

open-360-link, from the macOS app, numbers the same unit quite differently
(for example 0x0a as a feature bitmask with HDR, mirror, privacy and gesture
bits, and 0x0f as the USB mode switch) and says the 2C models take a 36-byte
video mode record where gimbal models take 8. That may be a newer protocol
revision. Whichever numbering our firmware uses, the lengths and `GET_INFO`
bits from probing should tell them apart.

### Unit 10 (`e307e649`)

- open-360-link: 0x01 gesture binding map, 0x02 host time and factory reset
  (sub-operations 4 and 5 reset the camera: **never write**), 0x03 device
  info, 0x04-0x05 image templates, 0x06 colour filter, 0x08 privacy and fill
  light, 0x09 "host PTZ" digital crop as u16 x, y, w, h in a 0-5140 space,
  0x0c default single or group tracking, 0x0e zoom 100-400.
- linkctl: 0x13 is the Link 2C digital crop instead, as u16 zoom, u16 x and y
  centre (normalised to 65535), u8 move step and u8 zoom step. Confirmed on
  our 2C Pro; see above.
- link2ctl: selector 17 on this unit reboots the camera. **Never write.**

### Unit 11 (`a8bd5df2`)

Selector 2 is a one-byte AI tracking switch according to linkctl and others,
and an auto framing mode according to schlarpc. 4 and 5 store and recall zoom
presets on the first Link.

## Behaviour to plan around

- XU writes are ignored unless the camera is streaming, so the backend can
  only apply most settings while iris holds the stream open.
- Space writes at least 100 ms apart; writes within about 50 ms are dropped.
  After a mode change, wait about 1.5 s before reading it back.
- Rapid repeated mode writes have hung the firmware for other people (it
  enumerates with no `/dev/video*` until replugged).
- Gestures change the mode on the camera, so the app has to watch for changes
  it didn't make: poll the status selector, and subscribe to V4L2 control
  events for standard controls.
- In its vendor "simple" mode the first Link lets the host read and write any
  file on the camera without authentication (schlarpc). One more reason
  never to send a mode switch.

## Sources

- link2ctl (MIT), Link 2: https://github.com/janszafranski/link2ctl
- open-360-link (MIT or Apache-2.0, "vibe coded" by its own account):
  https://github.com/lucasoskorep/open-360-link
- schlarpc's firmware teardown of the first Link (no license stated, so read
  only): https://github.com/schlarpc/insta360-link-firmware-re
- linkctl (MIT), Link 2C framing notes: https://github.com/spoterianski/linkctl
- Insta360's Link SDK, prebuilt libraries with no license given, so read only
  and never link or redistribute: https://github.com/Insta360Develop/Link-SDK
  and its docs at https://insta360develop.github.io/Insta360-Developer_Docs
- Not read yet: vrwallace/Insta360-Link-1-and-2-Controller-for-Linux,
  csmarshall/link-ctl, dtinth's write-up of the Link Controller WebSocket
  protocol.
