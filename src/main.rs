use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

use iris::device::uvc::Get;
use iris::device::{self, Camera, NodeKind};
use iris::probe::{self, SelectorReport};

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
    /// Show what a camera's extension units say about each of their controls.
    /// Only reads from the camera
    Probe {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05.
        /// Every camera if left out
        camera: Option<String>,
        /// Show whole values, rather than their first 64 bytes
        #[arg(long)]
        full: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List => list(),
        Command::Probe { camera, full } => probe(camera.as_deref(), full),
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
        println!("{}", camera_heading(&camera));
        for node in &camera.nodes {
            let kind = match node.kind {
                NodeKind::VideoCapture => "video",
                NodeKind::Metadata => "metadata",
                NodeKind::Other => "other",
            };
            println!("  {:<12} {kind}", node.path.display());
        }
        if let Some(serial) = &camera.usb.serial {
            println!("  serial       {serial}");
        }
    }
    Ok(())
}

fn probe(name: Option<&str>, full: bool) -> Result<()> {
    let cameras = match name {
        Some(name) => vec![device::find_camera(name)?],
        None => device::list_cameras()?,
    };
    for camera in cameras {
        println!("{}", camera_heading(&camera));
        for report in probe::probe(&camera)? {
            let unit = &report.unit;
            let bitmap: Vec<String> = unit.controls.iter().map(|b| format!("{b:02x}")).collect();
            println!();
            println!("unit {} {{{}}}", unit.id, unit.guid);
            println!(
                "  bNumControls {}, bmControls {}",
                unit.num_controls,
                bitmap.join(" ")
            );
            for selector in &report.selectors {
                print_selector(selector, full);
            }
        }
        println!();
    }
    Ok(())
}

fn print_selector(report: &SelectorReport, full: bool) {
    let info = match &report.info {
        Ok(info) => info,
        Err(error) => {
            println!("  selector {}: GET_INFO failed: {error}", report.selector);
            return;
        }
    };

    let mut flags = Vec::new();
    if info.supports_get() {
        flags.push("get");
    }
    if info.supports_set() {
        flags.push("set");
    }
    if info.disabled_by_auto_mode() {
        flags.push("disabled by auto mode");
    }
    if info.autoupdate() {
        flags.push("autoupdate");
    }
    if info.asynchronous() {
        flags.push("asynchronous");
    }
    let len = match &report.len {
        Some(Ok(len)) => format!("{len} bytes"),
        Some(Err(error)) => format!("GET_LEN failed: {error}"),
        None => String::new(),
    };
    println!(
        "  selector {}: info {:#04x} ({}), {len}",
        report.selector,
        info.0,
        flags.join(", ")
    );

    for value in &report.values {
        let label = match value.get {
            Get::Current => "cur",
            Get::Minimum => "min",
            Get::Maximum => "max",
            Get::Resolution => "res",
            Get::Default => "def",
        };
        match &value.result {
            Ok(bytes) => print_hex(label, bytes, full),
            Err(error) => println!("    {label}  failed: {error}"),
        }
    }
}

/// Prints bytes in rows of 16, with the row's offset after the first.
fn print_hex(label: &str, bytes: &[u8], full: bool) {
    const SHORT: usize = 64;
    let shown = if full {
        bytes
    } else {
        &bytes[..bytes.len().min(SHORT)]
    };
    if shown.is_empty() {
        println!("    {label}  (empty)");
        return;
    }
    for (row, chunk) in shown.chunks(16).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
        if row == 0 {
            println!("    {label}  {}", hex.join(" "));
        } else {
            println!("    {:>4} {}", row * 16, hex.join(" "));
        }
    }
    if shown.len() < bytes.len() {
        println!(
            "         ... {} more bytes (--full shows them)",
            bytes.len() - shown.len()
        );
    }
}

fn camera_heading(camera: &Camera) -> String {
    let usb = &camera.usb;
    format!(
        "{} ({}, firmware {})",
        camera.name(),
        usb.id,
        usb.firmware_version()
    )
}
