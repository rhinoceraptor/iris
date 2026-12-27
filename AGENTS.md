# CLAUDE.md

## What this is

A Linux desktop app, written in Rust, that does what the webcam vendors' own
apps do on Windows and macOS: Insta360 Link Controller, Elgato Camera Hub,
Logitech Capture, Logi Tune and G HUB. It controls the camera over USB
(framing, AI tracking, exposure, colour, gestures, microphone modes, privacy)
and runs a virtual camera with software framing, colour and effects that any
video call or streaming app can use.

**Goal:** feature parity with each vendor's app for that vendor's cameras,
built on one generic model of what a camera can do, so a new vendor is a new
backend rather than a new app. Anything a camera can't do itself, such as auto
framing on a C920, we do in software where that's practical.

It is not an OBS replacement: no scenes graph, recording or streaming beyond
what the vendor apps have. An OBS plugin may come later; keep the engine
usable without the GUI so that stays possible.

The tool is called **iris** (named 2026-12-24). The binary and library are
`iris`; the Cargo package is `iriscam`, since `iris` is taken on crates.io.
The repository directory is still `camgirl`, the placeholder name.

**Status:** early. `iris list` finds UVC cameras, and `iris probe` reads
what their extension units say about themselves. The device research is in
`docs/devices/`. The plan is in "Roadmap" at the end.

## Hard constraints

- **Never brick or reconfigure a camera.** Write only extension unit (XU)
  selectors that a backend lists as known, with the payload length checked
  against `GET_LEN`. Never send USB mode switches, firmware or file transfer
  commands, factory resets, or writes to serial number and licence
  selectors; each backend keeps a list of these and a test checks that no
  write path can reach them. Firmware updates are out of scope until we
  decide otherwise.
- **Probing is read only.** `iris probe` and anything that explores an
  unknown selector send only `GET_INFO`, `GET_LEN`, `GET_CUR`, `GET_MIN`,
  `GET_MAX`, `GET_RES` and `GET_DEF`.
- **Respect each camera's limits.** Backends rate limit writes where the
  firmware needs it (Insta360: at least 100 ms apart) and never loop on
  writes.
- **No root.** Everything runs as the desktop user, through `/dev/video*`
  (the `video` group or logind's `uaccess`) and `hidraw` where needed. Never
  use `UVCIOC_CTRL_MAP`, which needs root; use `UVCIOC_CTRL_QUERY`. We ship no
  kernel modules; v4l2loopback is the user's to install.
- **Pure Rust where we have a choice.** Approved C libraries: GTK4,
  libadwaita and their dependencies, libpipewire, and the Vulkan and GL
  loaders that wgpu opens at runtime. Ask before adding any other crate that
  links C. Neural network inference is pure Rust (decided 2026-12-24).
- **Licences.** iris is MPL-2.0. Dependencies and models must be compatible
  (MIT, Apache-2.0, BSD and the like). Never copy GPL code into the tree.
  Code from projects with no stated licence, and Insta360's Link SDK, is read
  only: learn from it, don't copy it, and never link or redistribute vendor
  binaries. MIT and Apache-2.0 code may be adapted, with credit in a comment.
- Aim for parity with what the vendor apps do, not for their look or
  structure. Don't add a feature only because one vendor app has it, unless
  it's for that vendor's cameras.

## Working style

- Writes to a camera's extension units that haven't been verified yet
  (decided 2026-12-24):
  - Go ahead without asking when another project has already written that
    selector on a model from the same family, and our camera's `GET_LEN`
    and `GET_INFO` match theirs. Use values inside the documented or
    reported range, put the old value back afterwards, and say what you
    wrote.
  - Ask first for selectors nobody has documented, and for the Insta360
    video mode record (unit 9 selector 2) until its layout on our camera is
    worked out, since rapid or wrong writes to it have hung cameras.
  - Never write anything on a backend's forbidden list.
  - Read only probing is always fine. If a camera stops responding, stop and
    say so; don't try to recover it with more commands.
- Ask before changing anything under "Hard constraints" or "Decisions and
  why".
- Update this file when a decision changes or a roadmap item is finished.
  Record decisions under the area they belong to, not as history. Record
  what you learn about a camera in `docs/devices/`, with the model, firmware
  version and date, and whether it was checked on hardware.
- Commits should be small-ish, 500 lines or less of code; lock files and
  tests don't count.
- When a change reaches a sensible commit point, stop and commit the change,
  with a short summary line.

## Waiting for Jack

Things that need a person in front of the camera, or a decision:

- Insta360 `gestures` and `noise_reduction` (unit 9 selectors 5 and 7) store
  and read back on the 2C Pro, but their effect isn't confirmed. To check:
  `iris set 2e1a:4c05 gestures=off --unverified`, then try a palm gesture
  (it should do nothing), then `gestures=on` and try again. For noise
  reduction, record the camera's microphone with it on and off. If they
  work, add `LINK_2C_PRO_FIRMWARE_2_00` to their `verified_on`.
- C920 `led_mode` writes the right bits but nobody has looked at the light.
  Start a stream (open `iris` on the C920), then `iris set 046d:082d
  led_mode=off --unverified` (the light should go out), `led_mode=blink`,
  and back to `led_mode=auto`. If it works, add a `Verified` entry for
  0x082d to it in `backend::logitech`.
- `iris virtual` (MJPEG passthrough to v4l2loopback) is untested, because
  v4l2loopback isn't loaded on this machine and loading it needs root. On
  NixOS:

  ```nix
  boot.extraModulePackages = [ config.boot.kernelPackages.v4l2loopback ];
  boot.kernelModules = [ "v4l2loopback" ];
  boot.extraModprobeConfig = ''
    options v4l2loopback devices=1 video_nr=10 card_label="iris" exclusive_caps=1
  '';
  ```

  Then `iris virtual 2e1a:4c05` and open the "iris" camera in a browser or
  `ffplay /dev/video10`.
- Check Firefox in a video call with the PipeWire camera (see README.md).
  Chromium 159 on GNOME listed only physical cameras by default. With
  `--enable-features=WebRtcPipeWireCamera` and desktop permission, a local
  WebRTC page listed "iris: Insta360 Link 2C Pro" and played 1920×1080
  video from `iris virtual 2e1a:4c05 --pipewire --size 1920x1080` (2026-12-25).
- Hotplug in the window is untested, because unplugging needs a person. With
  `iris` open on a camera: unplug it (the window should say it was
  unplugged), plug it back in (the preview should come back, with your
  saved settings), and plug in the other camera (it should join the list).

## Architecture

```
            ┌──────────── backends (generic UVC, Insta360, Logitech, Elgato) ──────────┐
camera ─────┤ controls: V4L2 controls, UVC XU queries, hidraw                         │
            └──────────────────────────────────────────────────────────────────────────┘
   │ frames (MJPEG, YUYV, NV12)
   v
capture -> decode -> GPU pipeline (crop and digital PTZ, colour, LUT, mirror,
                     segmentation mask -> blur or replace, overlays)
                  -> virtual camera (v4l2loopback, PipeWire) and the GUI preview
vision (face and person detection, segmentation) feeds framing and effects
```

One crate, like scry, split into modules. The engine (devices, backends,
capture, pipeline, outputs, profiles) doesn't depend on GTK. The GUI and the
CLI talk to it through commands and events in `protocol`, so the engine can
later move into a background service behind D-Bus without changing either.

| Module | Job |
|---|---|
| `device/` | Find cameras (sysfs, hotplug through a netlink uevent socket), open V4L2 nodes, parse UVC descriptors from sysfs to find units by GUID, `UVCIOC_CTRL_QUERY`, hidraw |
| `controls/` | The generic control model below: one list per camera of standard and verified vendor controls, grouped, and a `Writer` thread that keeps only the newest value per control, writes in the order asked, and spaces vendor writes. `controls::presentation` picks labels, the order within a group, units, and third-stop steps for ISO, shutter and exposure compensation by generic key |
| `backend/` | `generic` (whatever V4L2 offers), `insta360`, `logitech`, `elgato`. Each is a table of vendor controls (unit GUID, selector, encoding, the models it's verified on) and forbidden selectors, with quirks such as write spacing and "only while streaming". All XU writes go through `backend::write`, which refuses forbidden selectors and lengths that disagree with `GET_LEN`. `iris set` refuses controls not verified on the camera's model without `--unverified` |
| `capture` | Stream from a camera, choose formats, keep the stream open for backends that need it |
| `decode` | MJPEG and YUYV to frames. Pure Rust (zune-jpeg) first |
| `pipeline/` | wgpu: one render pass for crop, digital zoom and pan, mirror, 9:16, colour (brightness, contrast, saturation) and a `.cube` LUT (`pipeline::lut`), on RGBA frames. A blur stage later |
| `vision/` | Pure Rust inference: segmentation, face detection, the framing controller |
| `output/` | `v4l2loopback` (`device::v4l2::Output` for now, used by `iris virtual`), `pipewire`, and frames for the preview |
| `profiles` | Settings per camera as TOML in `$XDG_CONFIG_HOME/iris/cameras/`, named by serial number (or USB ID when the camera reports none, as the Link 2C Pro doesn't). A profile holds only the controls the user changed. The GUI applies it after the first frame, since Insta360 cameras ignore vendor writes until streaming. Settings for iris as a whole, such as whether the virtual camera is on, are `profiles::Settings` in `$XDG_CONFIG_HOME/iris/settings.toml` |
| `protocol` | Commands and events between the engine and its clients |
| `ui/` | In the binary, not the library, so the library never links GTK: GTK4 and libadwaita, with relm4. `iris` with no command opens it |
| `probe` | The read only probe of every extension unit selector, behind `iris probe` |
| `cli/` | In the binary, not the library: one module per command (`list`, `controls` with `get` and `set`, `watch`, `snapshot`, `virtual_camera`, `probe`); `main.rs` holds the argument definitions |

### The control model

Every feature is a control with a generic ID, a kind (integer range, float,
boolean, menu, rectangle, action) and a provider:

- **Hardware:** a standard UVC control, through V4L2.
- **Vendor:** an XU selector or a HID report, through a backend.
- **Software:** a pipeline stage.

When a camera and the pipeline can both do something (zoom, auto framing,
background blur), offer both and default to the camera. Backends may add
controls with a vendor-specific ID when nothing generic fits. Groups:

| Group | Controls |
|---|---|
| Image | brightness, contrast, saturation, hue, sharpness, gamma, colour filter or LUT |
| Exposure | auto exposure mode, exposure time, ISO or gain, compensation, lock, metering, anti-flicker, HDR, backlight compensation |
| White balance | auto, temperature, tint or gains |
| Focus | auto (continuous, face), manual position |
| Framing | zoom, pan, tilt, roll (mechanical or digital), field of view, mirror and flip, vertical 9:16, presets |
| AI framing | tracking (one person or a group), auto framing, composition style, tracking speed, bias, forbidden areas, DeskView, overhead, whiteboard, gestures and what they do |
| Effects | background blur, background replacement, chroma key, text and image overlays, a second camera picture in picture |
| Audio | the camera microphone's noise reduction and pickup modes |
| Device | privacy mode, LED, status and temperatures, save settings to the camera, information (model, firmware, serial) |

### Decisions and why

- **GTK4 and libadwaita, with relm4** (decided 2026-12-24). A native Linux
  desktop app. relm4's `gnome_47` feature sets the oldest versions we need
  (GTK 4.16, libadwaita 1.6); raise it only for a feature that needs it. The
  application ID is `io.github.rhinoceraptor.Iris`, after the GitHub
  repository. The preview starts with `gdk::MemoryTexture` and can move to
  `GdkDmabufTexture` if copying frames costs too much.
- **Pure Rust inference** (decided 2026-12-24): tract on the CPU first, since
  the models we need are small (a 192×192 segmentation model, a face
  detector). burn with its wgpu backend if tract is too slow. tract-linalg
  assembles its own SIMD kernels with `cc` at build time; it links no C
  library.
- **PP-HumanSeg for segmentation** (2026-12-24): PaddlePaddle's model,
  Apache-2.0, as OpenCV's model zoo converted it to ONNX. One 192×192
  frame takes 26.5 ms on one thread of the development machine's CPU.
  MediaPipe's selfie segmenter (also Apache-2.0) was the first choice, but
  it uses a custom TFLite operator (`Convolution2DTransposeBias`) that
  tract-tflite can't load, and converting it needs TensorFlow, which is
  broken in nixpkgs. RobustVideoMatting is GPL-3.0, so no.
- **iris owns the physical camera.** Only one process can stream a UVC
  camera, and Insta360 cameras ignore XU writes when nothing is streaming, so
  iris holds the stream and every other app uses the virtual camera.
- **Both virtual camera outputs.** v4l2loopback works with every app
  (browsers, Zoom, Discord, OBS) but needs a kernel module. A PipeWire camera
  node needs no module and is what the camera portal and Flatpak apps use.
  Both exist now, through `iris virtual` and `iris virtual --pipewire`.
  The pipewire crate generates its bindings with bindgen, so building needs
  libclang (the flake's `rustPlatform.bindgenHook`); nothing extra is
  linked at runtime beyond libpipewire.
- **Control the hardware through the kernel's interfaces,** not libusb, so
  we never detach `uvcvideo` and controls work while streaming.
- **Our own V4L2 and UVC ioctl code** through `rustix` or `libc`, small and
  tested against recorded descriptors, rather than a wrapper crate, unless a
  maintained crate turns out to cover what we need, including
  `UVCIOC_CTRL_QUERY`.
- **The GPU does the pixel work** through wgpu (Vulkan, falling back to GL).
  One frame through `pipeline` (upload, one pass, readback) takes 2.2 ms at
  1080p and 8.6 ms at 4K on the development machine's RTX 4070 SUPER,
  measured 2026-12-24 with the `decode-bench` example. wgpu loads Vulkan,
  EGL and libwayland at runtime (`wayland-sys` is built with `dlopen`), so it
  links no C.
  Decoding is on the CPU with zune-jpeg (`decode`), which is fast enough:
  on the development machine (i7-14700KF) one thread decodes the Link 2C
  Pro's 4K MJPEG in 8 ms on average (19 ms at worst), and 1080p in 3-4 ms,
  measured 2026-12-24 with `cargo run --release --example decode-bench`.
  Hardware decoding would mean VA-API, which links C, so it isn't needed.
  Slower machines may still want MJPEG passed straight through to the
  virtual camera when no effect is on.

### Open questions

- Ship model weights in the package, or download them on first use?
  Punted for now (2026-12-24): `vision::model_path` looks in
  `$XDG_DATA_HOME/iris/models/`, then `models/`, which is in this clone's
  `.git/info/exclude`. To get the segmentation model:
  `curl -L -o models/pphumanseg.onnx https://media.githubusercontent.com/media/opencv/opencv_zoo/main/models/human_segmentation_pphumanseg/human_segmentation_pphumanseg_2023mar.onnx`
- Which face detection model, after checking its licence.
- Is the PipeWire camera path good enough in Chrome and Firefox by default
  yet? Check before deciding which output is the default.
- The service split: when the window closes, keep the virtual camera running
  in a background service (D-Bus through zbus, started by a systemd user
  unit), or keep the GTK application running with no window?

## Hardware

Cameras we have: an **Insta360 Link 2C Pro** (2e1a:4c05) and a **Logitech
C920** (046d:082d). Elgato support needs a Facecam to work with.

What each vendor's cameras need is in `docs/devices/`:
`insta360.md`, `logitech.md`, `elgato.md`. How to work out an undocumented
protocol is in `docs/reverse-engineering.md`.

### Parity targets

| Vendor app | On the camera, over USB | In software on the host |
|---|---|---|
| Insta360 Link Controller | Video modes (tracking, auto framing, DeskView, whiteboard, overhead), gestures, HDR, exposure, ISO, shutter, compensation, white balance, focus, pan, tilt and zoom (digital on the 2C), presets, privacy, microphone modes, colour filters, mirror, vertical | Background blur, the virtual camera |
| Elgato Camera Hub | Exposure, ISO, anti-flicker, metering, noise reduction, field of view, digital zoom, save to the camera (some through HID) | To be checked |
| Logitech Capture | Field of view, focus, white balance, LED | Two camera scenes, text overlays, filters, chroma key, vertical video, profiles, the virtual camera |
| Logi Tune and G HUB | To be checked: RightSight, RightLight, HDR, Show Mode on newer cameras | To be checked |

## Platform

- Linux only. x86_64 and aarch64.
- Video4Linux2 with `uvcvideo`. v4l2loopback for one of the two virtual
  camera outputs, and PipeWire for the other.
- Development is on NixOS. Provide a `flake.nix` with a dev shell and a
  package. Don't suggest apt or dnf on the host, and don't assume `/usr/bin`
  paths.
- Unlike scry, iris isn't a static binary: it links GTK. The Nix package is
  wrapped with `wrapGAppsHook4`, and wgpu's Vulkan and GL loaders are on
  its library path.

## Commands

The dev shell comes from `flake.nix` (nixpkgs Rust, no overlay). `.envrc`
loads it through direnv: run `direnv allow` once, or use `nix develop`.

```sh
cargo build
cargo test                  # must pass with no camera plugged in
cargo clippy --all-targets -- -D warnings
cargo fmt
nix build                   # the package in result/bin/iris
nix flake check             # build and tests, clippy and fmt, as CI will run them
just hw-test                # #[ignore]d tests against the cameras plugged in
just screenshot OUT.png     # the GUI in a headless sway session, saved as a PNG
```

`just screenshot` (`tools/screenshot.sh`) runs iris under sway's headless
backend and captures it with grim, so the GUI can be checked without a
display and without opening windows on the desktop. Use it to look at GUI
changes before calling them done.

The dev shell has `v4l2-ctl` and `lsusb` for looking at cameras.

## Testing

- **Unit tests:** the control model, descriptor parsing, each backend's
  encoding and decoding of payloads, profiles, the protocol. They run without
  a camera, against descriptors and V4L2 answers recorded from real cameras
  in `tests/fixtures/`, through a fake device.
- **Hardware tests:** `#[ignore]` tests that use real cameras, run with
  `just hw-test`. They skip a camera that isn't plugged in, put every control
  back as they found it, and only write through verified controls. They're
  in `tests/hardware.rs`.
- **Pipeline tests:** compare stage output with reference images, within a
  tolerance, where a GPU or a software Vulkan driver (lavapipe) is available.

A backend control isn't finished until it has been checked on a real camera.
Record the model and firmware it was checked on next to the control. If you
can't run a hardware test, say so and give the exact command to run. Never
claim that an untested control works.

## Findings

Linux:
- Kernel uevents (netlink group 1, which needs no root) arrive before udev
  has set a new node's permissions, and each of a camera's nodes has its own
  event. So on a change we wait (`hotplug::SETTLE_TIME`) and list the
  cameras again, retrying if a node can't be opened yet.
- On the development machine, Vulkan clients print `panvk_physical_device.c:
  failed to open device '' (VK_ERROR_INCOMPATIBLE_DRIVER)`: NixOS's Mesa
  installs every driver's ICD, including Mali's (panfrost), which finds no
  device. It's harmless; GTK and wgpu go on to the NVIDIA GPU (wgpu picks the
  RTX 4070 SUPER), and `GSK_RENDERER=gl` silences GTK's copy. The machine
  also has llvmpipe (lavapipe), a software Vulkan driver.

Cameras:
- The Link 2C Pro sets all 32 bits of `bmControls` on each XU while claiming
  11 controls, so the descriptor doesn't say which selectors exist.
- The Link 2C Pro exposes no exposure control through standard UVC; it's all
  in the XUs. Its `power_line_frequency` reads 3 (UVC 1.5's "auto"), past the
  end of the 0-2 menu uvcvideo gives a UVC 1.1 camera.
- The Link 2C Pro (firmware 2.00) answers `GET_INFO` and `GET_LEN` on all 32
  selectors of its three XUs, and unit 9's lengths match link2ctl's Link 2
  table exactly. Details in `docs/devices/insta360.md`.
- `iris probe` output includes serial numbers (unit 9 selector 12 on the
  Link 2C Pro). Keep raw probe output out of the repository, and leave serial
  numbers out of `docs/devices/`.
- uvcvideo only lets `UVCIOC_CTRL_QUERY` reach selectors set in a unit's
  `bmControls` (others get `ENOENT`), enforces the length from `GET_LEN`
  (`ENOBUFS`), and refuses `GET_CUR` or `SET_CUR` when `GET_INFO` doesn't
  allow it (`EBADRQC`). Checked in `uvc_xu_ctrl_query` in `uvc_ctrl.c`.
- Don't trust a vendor control's GET_MIN, GET_MAX and GET_RES: the Link 2C
  Pro reports zeros for ISO and shutter, and a wrong range for exposure
  compensation. Work ranges out from documentation and by testing.
- On the Link 2C Pro, manual exposure settings written while streaming stay
  after the stream closes and through the next stream.
- Check that lens covers are off before judging a camera's picture: on
  2026-12-24 both cameras had theirs on, and their black frames looked like
  a bug.
- Insta360 cameras ignore XU writes unless streaming, drop writes less than
  about 50 ms apart, and have hung on rapid repeated mode writes.
- The Link 2C Pro can lose XU writes sent before the first frame of a
  stream, so `iris set` and the GUI wait for one.
- The C920's six XUs don't show up as V4L2 controls on kernel 6.18. A 2026
  patch series moves uvcdynctrl's Logitech mappings into `uvcvideo`, so this
  depends on the kernel version.

## Reference projects

- link2ctl (MIT, Python and GTK4), Insta360 Link 2: https://github.com/janszafranski/link2ctl
- open-360-link (MIT or Apache-2.0, Rust), Insta360 Link family: https://github.com/lucasoskorep/open-360-link
- linkctl (MIT), Insta360 CLI with Link 2C framing notes: https://github.com/spoterianski/linkctl
- schlarpc's Insta360 Link firmware teardown (no licence; read only): https://github.com/schlarpc/insta360-link-firmware-re
- Insta360 Link SDK (vendor binaries, no licence; read only): https://github.com/Insta360Develop/Link-SDK
- facecam-ubuntu, Elgato Facecam on Linux: https://copyleftdev.github.io/facecam-ubuntu/
- Kernel UVC driver docs, for `UVCIOC_CTRL_QUERY`: https://docs.kernel.org/userspace-api/media/drivers/uvcvideo.html
- backscrub and webcam-filters, earlier Linux background effects for ideas.

## Roadmap

Roughly in order, but pick what unblocks the most. Each stage ends usable.

### 1. Devices and the CLI
- [x] Find cameras through sysfs; tell capture nodes from metadata nodes;
      read VID, PID, serial and firmware.
- [x] Parse UVC descriptors from sysfs, and find units by GUID.
- [x] V4L2 controls: list, get, set.
- [x] V4L2 control change events, and `iris watch`.
- [x] `UVCIOC_CTRL_QUERY`, with the read only probe as `iris probe DEVICE`:
      every XU selector's `GET_INFO`, `GET_LEN` and current value.
- [x] Probe the Link 2C Pro and the C920. Record the results in
      `docs/devices/` and the descriptors in `tests/fixtures/`.
- [x] Hotplug: watch for cameras arriving and leaving (netlink uevents),
      in `device::hotplug` and `iris watch`. Tried with both cameras
      unplugged and replugged.
- [x] `iris list`, `iris controls`, `iris get`, `iris set` for standard
      controls.

### 2. The Insta360 backend
- [x] Match the probe results on the 2C Pro to the selector tables in
      `docs/devices/insta360.md`, and decide which numbering it uses: unit 9
      is link2ctl's (the vendor app's `ControlSelector` enum).
- [ ] Work out the 61-byte video mode record on the 2C Pro.
- [x] Exposure mode, ISO and shutter, verified on the 2C Pro (firmware
      2.00), through `iris set` with `backend::insta360`.
- [x] Exposure compensation (hundredths of an EV), verified the same way.
- [x] Shutter priority and ISO priority (exposure modes 4 and 8), verified
      on the 2C Pro (firmware 2.00). The held value is written through
      manual (`VendorControl::write_via`), since the camera ignores it in
      those modes.
- [ ] HDR, white balance, colour filters, mirror. HDR, mirror and
      vertical flip (unit 9 selector 27, a bitmask) are verified on the 2C
      Pro; white balance is standard UVC on it. Colour filters are left.
- [ ] Video modes, tracking speed and style, digital pan, tilt and zoom on the
      2C, presets. Digital pan and tilt (unit 10 selector 19) are verified
      on the 2C Pro and replace its standard pan and tilt, which do nothing;
      zoom is the standard control.
- [ ] Gestures, privacy mode, microphone modes, device status. Gestures on
      or off and noise reduction are written and read back, waiting on a
      check of their effect (see "Waiting for Jack").
- [ ] Each control verified on the 2C Pro before it's offered.

### 3. Capture, preview and the GUI
- [ ] Stream with format selection, holding the stream for backends that
      need it. Basic mmap streaming is in `device::v4l2::Stream`, used by
      `iris snapshot`.
- [x] MJPEG and YUYV decoding; measure 4K MJPEG.
- [x] GTK4 window: camera list, preview, control panels built from the
      control model. The preview streams 1080p MJPEG, decoded by `decode` on
      a thread that also feeds the virtual camera (`ui::preview`); the panel
      is `ui::controls`.

### 4. Virtual camera and pipeline
- [ ] v4l2loopback output, passthrough first. `device::v4l2::Output` and
      `iris virtual` pass MJPEG through; untested until v4l2loopback is
      loaded (see "Waiting for Jack"). Then a switch for it in the window.
- [x] wgpu pipeline: crop and digital zoom, colour adjustments, `.cube`
      LUTs, mirror, vertical 9:16, all in one render pass in `pipeline`,
      tested on the GPU (skipped where there's none). Its settings are
      software controls (`iris_zoom`, `iris_mirror`, `iris_lut` and so on)
      in the control model, saved in profiles. The preview thread runs
      frames through it, for the preview and the PipeWire camera, only
      while one is changed from its default. LUTs are the `.cube` files in
      `$XDG_CONFIG_HOME/iris/luts/`, offered as "Colour filter" when there
      are any.
- [x] PipeWire camera output: `output::pipewire`, a YUY2 Video/Source node
      with the Camera role, through `iris virtual --pipewire`. Checked on
      2026-12-24 by capturing it with GStreamer's `pipewiresrc`, from both
      the command and the window's "Virtual camera" switch.

### 5. Profiles and hotplug
- [ ] Settings per camera, applied again on reconnect and resume. Saved
      and applied when the GUI opens a camera, and again when it comes back
      after being unplugged (not yet tried; see "Waiting for Jack"). Resume
      from suspend isn't handled yet.
- [ ] Saving to the camera where it can (Insta360's startup settings, the
      Facecam's flash).

### 6. Logitech
- [ ] Match the C920's XUs to known Logitech controls (LED, focus, and so on).
      `backend::logitech` has the LED mode (written, not yet confirmed by
      eye), and forbids unit 6.
- [ ] Logitech Capture's software features: two camera layouts, text
      overlays, chroma key, filters.

### 7. Vision
- [ ] Person segmentation: background blur and replacement. Blur works
      (`vision::segmentation::Worker` on its own thread, the pipeline's
      blur passes, the "Background blur" control), checked in the window
      on the Link 2C Pro. At full strength the blur shows faint banding
      from sample spacing; replacement is still to do.
- [ ] Face detection and a software framing controller (smooth digital pan
      and zoom) for cameras without AI framing.

### 8. Elgato
- [ ] Get a Facecam, probe it, capture Camera Hub's traffic, write the
      backend including its HID protocol.

### Later
- [ ] A background service on D-Bus, so the virtual camera outlives the
      window.
- [x] Tray icon and quick controls via `ui::tray` (ksni). With a tray host,
      closing hides the window and keeps GTK and the camera running.
      Quit Iris or Ctrl+Q ends the session. On GNOME 51, `data/gnome`
      anchors the single-column GTK view (`ui::compact`) beneath the icon.
      The fallback menu opens it through Quick controls.
- [ ] A NixOS module that sets up v4l2loopback and the service.
- [ ] More vendors: OBSBOT, newer Logitech (Brio 500 series, MX Brio), Razer
      Kiyo, Anker.
- [ ] An OBS plugin, built on the engine.
- [ ] Software audio processing for the camera's microphone.
