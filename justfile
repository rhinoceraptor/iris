# Build and test recipes. Run `just` to list them.

default:
    @just --list

build:
    cargo build

test:
    cargo test

# Tests that need real cameras plugged in. They only write to a camera
# through controls a backend has marked as verified.
hw-test *filters="":
    cargo test -- --ignored --test-threads=1 {{filters}}

clippy:
    cargo clippy --all-targets -- -D warnings

fmt:
    cargo fmt

check:
    nix flake check

# Live MJPEG decoding needs optimizations to keep up at 1080p.
run *args="":
    cargo run --release -- {{args}}

# Screenshot the GUI in a headless sway session, without a display
screenshot out="screenshot.png" seconds="3":
    cargo build
    nix shell nixpkgs#sway nixpkgs#grim -c tools/screenshot.sh {{out}} {{seconds}}

# Register the development build with GNOME. Run again after moving this checkout.
install-desktop:
    #!/usr/bin/env bash
    set -eu
    cargo build --release
    data="${XDG_DATA_HOME:-$HOME/.local/share}"
    id=io.github.rhinoceraptor.Iris
    install -Dm644 "data/$id.svg" "$data/icons/hicolor/scalable/apps/$id.svg"
    mkdir -p "$data/applications"
    sed "s|^Exec=iris$|Exec=\"$PWD/target/release/iris\"|" "data/$id.desktop" > "$data/applications/$id.desktop"
