//! Notice when cameras are plugged in or unplugged, from the kernel's uevents
//! on a netlink socket.
//!
//! We listen to the kernel's own events rather than udev's, so we need no
//! libudev and no udev running. The catch is that a kernel event arrives
//! before udev has set the new device node's permissions, so a node may not
//! be openable for a moment. And one camera brings several nodes, each with
//! its own event. So this only reports that video devices changed, and the
//! caller should wait a little and then list the cameras again.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

/// How long to wait after a change before listing cameras again, to let a
/// camera's nodes all appear and udev set their permissions.
pub const SETTLE_TIME: std::time::Duration = std::time::Duration::from_millis(500);

/// A netlink socket subscribed to the kernel's uevents.
pub struct HotplugMonitor {
    socket: OwnedFd,
}

/// What a uevent said about a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uevent {
    /// "add", "remove", "change", "bind" and so on.
    pub action: String,
    pub subsystem: Option<String>,
    /// The node's name under /dev, such as "video0", if it has one.
    pub devname: Option<String>,
}

/// The netlink multicast group the kernel sends uevents to. udev sends its
/// own, processed, events to group 2.
const KERNEL_UEVENT_GROUP: u32 = 1;

impl HotplugMonitor {
    pub fn new() -> io::Result<HotplugMonitor> {
        // SAFETY: socket() takes no pointers.
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                libc::NETLINK_KOBJECT_UEVENT,
            )
        };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: socket() just returned this descriptor, and nothing else
        // owns it.
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };

        // SAFETY: sockaddr_nl is plain data, for which all zeroes is valid.
        let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        address.nl_groups = KERNEL_UEVENT_GROUP;
        // SAFETY: we pass a sockaddr_nl and its size.
        let result = unsafe {
            libc::bind(
                socket.as_raw_fd(),
                (&address as *const libc::sockaddr_nl).cast(),
                size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(HotplugMonitor { socket })
    }

    /// Reads every uevent waiting on the socket, and returns whether any was
    /// for a video device. Doesn't block: poll the socket for readability
    /// first.
    pub fn video_devices_changed(&self) -> io::Result<bool> {
        let mut changed = false;
        let mut buffer = vec![0u8; 8192];
        loop {
            // SAFETY: we pass the buffer and its length.
            let received = unsafe {
                libc::recv(
                    self.socket.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    0,
                )
            };
            if received == -1 {
                let error = io::Error::last_os_error();
                match error.kind() {
                    io::ErrorKind::WouldBlock => return Ok(changed),
                    io::ErrorKind::Interrupted => continue,
                    _ => return Err(error),
                }
            }
            let message = &buffer[..received as usize];
            if let Some(event) = parse_uevent(message)
                && event.subsystem.as_deref() == Some("video4linux")
            {
                changed = true;
            }
        }
    }
}

impl AsFd for HotplugMonitor {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

/// Parses a kernel uevent: a header such as `add@/devices/...`, then
/// `KEY=value` fields, each ending in a NUL byte. Returns `None` for anything
/// else, such as udev's events, which start with "libudev".
fn parse_uevent(message: &[u8]) -> Option<Uevent> {
    let mut fields = message.split(|&byte| byte == 0);
    let header = fields.next()?;
    if !header.contains(&b'@') {
        return None;
    }

    let mut action = None;
    let mut subsystem = None;
    let mut devname = None;
    for field in fields {
        let field = String::from_utf8_lossy(field);
        let Some((key, value)) = field.split_once('=') else {
            continue;
        };
        match key {
            "ACTION" => action = Some(value.to_string()),
            "SUBSYSTEM" => subsystem = Some(value.to_string()),
            "DEVNAME" => devname = Some(value.to_string()),
            _ => {}
        }
    }
    Some(Uevent {
        action: action?,
        subsystem,
        devname,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_video_node_arriving() {
        let message =
            b"add@/devices/pci0000:00/0000:00:14.0/usb1/1-9/1-9.3/1-9.3:1.0/video4linux/video0\0\
            ACTION=add\0\
            DEVPATH=/devices/pci0000:00/0000:00:14.0/usb1/1-9/1-9.3/1-9.3:1.0/video4linux/video0\0\
            SUBSYSTEM=video4linux\0\
            MAJOR=81\0\
            MINOR=0\0\
            DEVNAME=video0\0\
            SEQNUM=5432\0";
        let event = parse_uevent(message).unwrap();
        assert_eq!(event.action, "add");
        assert_eq!(event.subsystem.as_deref(), Some("video4linux"));
        assert_eq!(event.devname.as_deref(), Some("video0"));
    }

    #[test]
    fn ignores_udev_messages() {
        let message = b"libudev\0\xfe\xed\xca\xfe";
        assert_eq!(parse_uevent(message), None);
    }
}
