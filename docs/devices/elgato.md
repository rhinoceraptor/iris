# Elgato Facecam

Notes for the `elgato` backend. We don't have an Elgato camera yet, so
nothing here has been checked. USB vendor `0fd9`; look up each model's
product ID from a real device rather than trusting a list.

## What's known

From the facecam-ubuntu project's docs (its repository wasn't reachable, so
its license is unknown and its code is read only):

- The original Facecam (firmware 4.09) has one extension unit,
  `a8e5782b-36e6-4fa1-87f8-83e32b323124`, with nine vendor controls whose
  selectors aren't documented there.
- Standard controls: brightness (0-255), contrast (0-10), saturation (0-63),
  sharpness (0-4), white balance (auto, 2800-12500 K), power line frequency,
  auto exposure (auto or shutter priority), exposure time (100 µs units),
  digital zoom (1-31).
- Noise reduction, metering mode (average or centre weighted), saving
  settings to the camera's flash, USB transfer mode (bulk or isochronous) and
  firmware update need a proprietary HID protocol, which Camera Hub uses.
- Settings reset when the camera is unplugged, unless saved to flash.

## What Camera Hub offers

Not read yet: Elgato's help pages refuse automated fetches. From memory, to be
checked against the app: picture controls, shutter and ISO, anti-flicker,
metering, noise reduction, field of view and digital zoom, HDR on newer
models, and saving all of it to the camera so it applies on any computer.
Newer models (Facecam MK.2, Facecam Pro, Facecam 4K) add digital pan and
tilt and more.

## Getting the protocol

Capture Camera Hub's USB traffic in a Windows VM with the camera passed
through, using usbmon and Wireshark on the host. See
`docs/reverse-engineering.md`.

## Sources

- facecam-ubuntu docs: https://copyleftdev.github.io/facecam-ubuntu/device/controls.html
