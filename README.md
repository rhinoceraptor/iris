iris
----

Webcam controls, framing and effects for Linux, with a virtual camera.

iris aims to do on Linux what the vendors' own webcam apps do on Windows and
macOS, such as Insta360 Link Controller, Elgato Camera Hub and Logitech
Capture. It sets what the camera can do itself over USB, such as AI tracking,
framing modes, exposure, HDR and gestures. It adds what the camera can't do
in software, such as background blur and auto framing, and sends the result
to a virtual camera that video call and streaming apps can use.

Nothing works yet. The plan is in [CLAUDE.md](CLAUDE.md), and what we know
about each vendor's cameras is in [docs/devices](docs/devices).

## Cameras

The first targets are the Insta360 Link family (starting with the Link 2C
Pro) and Logitech webcams (starting with the C920). Elgato Facecams come
next. Any UVC camera gets its standard controls.

## Building

Development uses Nix. `nix develop` gives a shell with the tools, and
`nix build` builds the app in `result/bin/iris`. `cargo test` runs without a
camera plugged in.

## License

MPL-2.0.
