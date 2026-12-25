mod cli;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use cli::snapshot::parse_size;

/// Webcam controls, framing and effects for Linux, with a virtual camera.
/// Opens the window when run without a command.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List the UVC cameras plugged in
    List,
    /// Show a camera's standard controls and their values
    Controls {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05.
        /// Every camera if left out
        camera: Option<String>,
    },
    /// Print the value of one of a camera's standard controls
    Get {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// The control's name as `iris controls` shows it, such as brightness
        control: String,
    },
    /// Set standard controls, such as `iris set /dev/video0 brightness=60`
    Set {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// NAME=VALUE for each control. A menu takes an item's name or
        /// number, a boolean on or off, and a button just its name
        #[arg(required = true)]
        settings: Vec<String>,
        /// Allow vendor controls that haven't been checked on this camera
        /// model yet
        #[arg(long)]
        unverified: bool,
    },
    /// Print changes to cameras' standard controls as they happen, and
    /// cameras being plugged in and unplugged, until interrupted
    Watch {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05.
        /// Every camera if left out
        camera: Option<String>,
    },
    /// Save one MJPEG frame from a camera to a file
    Snapshot {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// Where to write the JPEG
        file: PathBuf,
        /// The frame size to ask for, such as 1920x1080. The camera picks
        /// the nearest it has
        #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
        size: (u32, u32),
        /// How many frames to throw away first, while the camera's automatic
        /// exposure and white balance settle
        #[arg(long, default_value_t = 30)]
        skip: u32,
    },
    /// Send a camera's video to a virtual camera for other apps to use, until
    /// interrupted: a v4l2loopback device, where MJPEG passes straight
    /// through, or with --pipewire a PipeWire camera
    Virtual {
        /// A device node such as /dev/video0, or a USB ID such as 2e1a:4c05
        camera: String,
        /// The v4l2loopback device to write to. The first one found if left
        /// out
        #[arg(long, conflicts_with = "pipewire")]
        output: Option<PathBuf>,
        /// Make a PipeWire camera instead, which needs no kernel module.
        /// Frames are decoded and sent as YUY2
        #[arg(long)]
        pipewire: bool,
        /// The frame size to ask the camera for
        #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
        size: (u32, u32),
    },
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
    let Some(command) = cli.command else {
        ui::run();
        return ExitCode::SUCCESS;
    };
    let result = match command {
        Command::List => cli::list::list(),
        Command::Controls { camera } => cli::controls::controls(camera.as_deref()),
        Command::Get { camera, control } => cli::controls::get(&camera, &control),
        Command::Set {
            camera,
            settings,
            unverified,
        } => cli::controls::set(&camera, &settings, unverified),
        Command::Watch { camera } => cli::watch::watch(camera.as_deref()),
        Command::Snapshot {
            camera,
            file,
            size,
            skip,
        } => cli::snapshot::snapshot(&camera, &file, size, skip),
        Command::Virtual {
            camera,
            pipewire: true,
            size,
            ..
        } => cli::virtual_camera::pipewire_camera(&camera, size),
        Command::Virtual {
            camera,
            output,
            size,
            pipewire: false,
        } => cli::virtual_camera::virtual_camera(&camera, output.as_deref(), size),
        Command::Probe { camera, full } => cli::probe::probe(camera.as_deref(), full),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("iris: {error:#}");
            ExitCode::FAILURE
        }
    }
}
