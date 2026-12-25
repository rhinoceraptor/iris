{
  description = "iris: webcam controls, framing and effects for Linux, with a virtual camera";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      # Libraries the app links (GTK, PipeWire) or loads at runtime (wgpu's
      # Vulkan and GL backends).
      buildLibs =
        pkgs: with pkgs; [
          gtk4
          libadwaita
          pipewire
        ];
      runtimeLibs =
        pkgs: with pkgs; [
          vulkan-loader
          libGL
        ];

      iris =
        pkgs:
        pkgs.rustPlatform.buildRustPackage {
          pname = "iris";
          version = "0.1.0";
          src = pkgs.lib.cleanSource ./.;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [
            pkg-config
            wrapGAppsHook4
            # The pipewire crate generates its bindings with bindgen.
            rustPlatform.bindgenHook
          ];
          buildInputs = buildLibs pkgs;
          postInstall = ''
            install -Dm644 data/*.desktop -t $out/share/applications
            install -Dm644 data/*.svg -t $out/share/icons/hicolor/scalable/apps
            panel=$out/share/gnome-shell/extensions/iris@rhinoceraptor.github.io
            install -Dm644 data/gnome/* -t "$panel"
            install -m644 data/*.svg "$panel/iris.svg"
          '';
          # wgpu dlopens Vulkan and GL, so they don't show up as links.
          preFixup = ''
            gappsWrapperArgs+=(--prefix LD_LIBRARY_PATH : ${pkgs.lib.makeLibraryPath (runtimeLibs pkgs)})
          '';
          # Tests must pass without a camera. Hardware tests are #[ignore]d.
          doCheck = true;
          meta = {
            license = pkgs.lib.licenses.mpl20;
            mainProgram = "iris";
          };
        };
    in
    {
      packages = forAllSystems (pkgs: {
        default = iris pkgs;
      });

      checks = forAllSystems (pkgs: {
        build = iris pkgs;
        clippy = (iris pkgs).overrideAttrs (old: {
          pname = "iris-clippy";
          nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
          buildPhase = "cargo clippy --all-targets --offline -- -D warnings";
          installPhase = "touch $out";
          doCheck = false;
        });
        fmt =
          pkgs.runCommand "iris-fmt"
            {
              nativeBuildInputs = [
                pkgs.cargo
                pkgs.rustfmt
              ];
            }
            ''
              cd ${pkgs.lib.cleanSource ./.}
              cargo fmt --check
              touch $out
            '';
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages =
            with pkgs;
            [
              cargo
              rustc
              clippy
              rustfmt
              rust-analyzer
              just
              pkg-config
              # For looking at cameras while developing: v4l2-ctl, lsusb.
              v4l-utils
              usbutils
            ]
            ++ buildLibs pkgs;
          # The pipewire crate's bindgen needs libclang, and the C headers.
          inputsFrom = [ (iris pkgs) ];
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (runtimeLibs pkgs);
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
