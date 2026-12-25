use anyhow::Result;

use iris::device;
use iris::device::uvc::Get;
use iris::probe::{self, SelectorReport};

use super::camera_heading;

pub(crate) fn probe(name: Option<&str>, full: bool) -> Result<()> {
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
