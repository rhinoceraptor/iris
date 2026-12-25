use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

use iris::device::{self, NodeKind};

/// Webcam controls, framing and effects for Linux, with a virtual camera.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the UVC cameras plugged in
    List,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List => list(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("iris: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn list() -> Result<()> {
    let cameras = device::list_cameras()?;
    if cameras.is_empty() {
        println!("No UVC cameras found.");
        return Ok(());
    }
    for camera in cameras {
        let usb = &camera.usb;
        println!(
            "{} ({}, firmware {})",
            camera.name(),
            usb.id,
            usb.firmware_version()
        );
        for node in &camera.nodes {
            let kind = match node.kind {
                NodeKind::VideoCapture => "video",
                NodeKind::Metadata => "metadata",
                NodeKind::Other => "other",
            };
            println!("  {:<12} {kind}", node.path.display());
        }
        if let Some(serial) = &usb.serial {
            println!("  serial       {serial}");
        }
    }
    Ok(())
}
