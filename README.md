iris
----

Webcam controls, framing and effects for Linux, with a virtual camera.

iris aims to do on Linux what the vendors' own webcam apps do on Windows and
macOS, such as Insta360 Link Controller, Elgato Camera Hub and Logitech
Capture. It sets what the camera can do itself over USB, such as AI tracking,
framing modes, exposure, HDR and gestures. It adds what the camera can't do
in software, such as background blur and auto framing, and sends the result
to a virtual camera that video call and streaming apps can use.

The plan is in [AGENTS.md](AGENTS.md), and what we know
about each vendor's cameras is in [docs/devices](docs/devices).

## Cameras

The first targets are the Insta360 Link family (starting with the Link 2C
Pro) and Logitech webcams (starting with the C920). Elgato Facecams come
next. Any UVC camera gets its standard controls.

## Building

Development uses Nix. `nix develop` gives a shell with the tools, and
`nix build` builds the app in `result/bin/iris`. `cargo test` runs without a
camera plugged in.

## Desktop and tray

The Nix package includes the launcher and icon. For a development checkout,
`just install-desktop` registers the release build in your user applications
menu. Run it again if you move the checkout.

On GNOME 51, run `just install-panel` to install the launcher and the
**Iris Camera Controls** extension from this checkout. Sign out and back
in if GNOME hasn't discovered it yet. For a system installation, the Nix
package includes the extension under `share/gnome-shell/extensions`.

Click the Iris icon in the top bar for a live preview, camera selector,
virtual camera switch and a scrollable column of all camera controls.
Press Escape or click away to dismiss it. The expand button opens the full
window. GTK renders both views from one camera session. The extension
positions the compact window and never receives camera frames.

Other StatusNotifier trays, including GNOME's AppIndicator extension,
offer the same view through **Quick controls**. Its position is up to
the window manager. The fallback menu also has shortcuts for switching
cameras, sharing the virtual camera, mirroring and background blur.

**Closing the window keeps the camera active** while the tray is available.
Use the quit button, **Quit Iris** or Ctrl+Q to release the camera. Without a tray host, closing
the window exits.

## Using iris in a browser call

Run `just run`, select a camera and turn on **Virtual camera**. Keep iris
open. The switch publishes a PipeWire source with the camera name prefixed
by `iris: `, for example **iris: Insta360 Link 2C Pro**.
Browsers using only V4L2 will list the physical cameras and miss iris.

If iris is missing, enable PipeWire camera capture in your browser.

- **Chromium** — open `chrome://flags/#enable-webrtc-pipewire-camera`,
  choose **Enabled** and relaunch.
- **Firefox** — open `about:config`, set
  `media.webrtc.camera.allow-pipewire` to `true` and restart.

Keep the browser focused when requesting camera access. Allow the desktop
camera prompt and the site's camera request, then select the **iris**
entry in the call's video settings. Choosing the physical camera directly
can fail because iris is already streaming from it.

To check whether iris is publishing, run `wpctl status` and look under
Video Sources while the switch is on.

## License

MPL-2.0.
