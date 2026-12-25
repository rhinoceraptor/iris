use anyhow::Result;

use iris::device::{self, NodeKind};

use super::camera_heading;

pub(crate) fn list() -> Result<()> {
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
