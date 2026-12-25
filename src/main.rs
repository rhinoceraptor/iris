use clap::Parser;

/// Webcam controls, framing and effects for Linux, with a virtual camera.
#[derive(Parser)]
#[command(version)]
struct Cli {}

fn main() {
    Cli::parse();
}
