//! V4L2 control events: word from the driver that a control's value, flags
//! or range changed, whether through another file handle (another app), or
//! by the camera itself for controls it updates on its own.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::time::Duration;

use super::controls::V4L2_CTRL_FLAG_INACTIVE;
use super::{VideoDevice, ior, iow};

/// A change to one control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlEvent {
    pub id: u32,
    /// `V4L2_EVENT_CTRL_CH_*` bits saying what changed.
    pub changes: u32,
    /// The control's value, flags and range after the change.
    pub value: i32,
    pub flags: u32,
    pub minimum: i32,
    pub maximum: i32,
    pub step: i32,
    pub default: i32,
}

impl ControlEvent {
    pub fn value_changed(&self) -> bool {
        self.changes & V4L2_EVENT_CTRL_CH_VALUE != 0
    }

    pub fn flags_changed(&self) -> bool {
        self.changes & V4L2_EVENT_CTRL_CH_FLAGS != 0
    }

    pub fn range_changed(&self) -> bool {
        self.changes & V4L2_EVENT_CTRL_CH_RANGE != 0
    }

    /// The control has no effect now, as with `Control::is_inactive`.
    pub fn is_inactive(&self) -> bool {
        self.flags & V4L2_CTRL_FLAG_INACTIVE != 0
    }
}

impl AsFd for VideoDevice {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl VideoDevice {
    /// Asks the driver to report changes to a control. There's no way to
    /// subscribe to every control at once, so call this for each one.
    pub fn subscribe_control_events(&self, id: u32) -> io::Result<()> {
        let mut subscription = v4l2_event_subscription {
            type_: V4L2_EVENT_CTRL,
            id,
            flags: 0,
            reserved: [0; 5],
        };
        // SAFETY: VIDIOC_SUBSCRIBE_EVENT takes a v4l2_event_subscription.
        unsafe { self.ioctl(VIDIOC_SUBSCRIBE_EVENT, &mut subscription) }
    }

    /// Waits until an event is ready, for at most `timeout`. Returns whether
    /// one is.
    pub fn wait_for_event(&self, timeout: Duration) -> io::Result<bool> {
        let mut pollfd = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLPRI,
            revents: 0,
        };
        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        loop {
            // SAFETY: we pass one pollfd, and say so.
            let result = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
            if result >= 0 {
                return Ok(result > 0);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// Takes the next control event off the queue, if there is one. Events of
    /// other types are skipped, though we never subscribe to any.
    pub fn next_control_event(&self) -> io::Result<Option<ControlEvent>> {
        loop {
            let mut event = v4l2_event::default();
            // SAFETY: VIDIOC_DQEVENT fills in a v4l2_event.
            match unsafe { self.ioctl(VIDIOC_DQEVENT, &mut event) } {
                Ok(()) => {}
                // The queue is empty.
                Err(error) if error.raw_os_error() == Some(libc::ENOENT) => return Ok(None),
                Err(error) => return Err(error),
            }
            if event.type_ != V4L2_EVENT_CTRL {
                continue;
            }
            return Ok(Some(ControlEvent::from_payload(event.id, &event.u.0)));
        }
    }
}

impl ControlEvent {
    /// Reads a `struct v4l2_event_ctrl` out of an event's payload.
    fn from_payload(id: u32, payload: &[u8; 64]) -> ControlEvent {
        let u32_at = |offset: usize| {
            let mut field = [0u8; 4];
            field.copy_from_slice(&payload[offset..offset + 4]);
            u32::from_ne_bytes(field)
        };
        ControlEvent {
            id,
            changes: u32_at(0),
            // `value` shares its place with an __s64 `value64`; uvcvideo
            // only uses the 32-bit one.
            value: u32_at(8) as i32,
            flags: u32_at(16),
            minimum: u32_at(20) as i32,
            maximum: u32_at(24) as i32,
            step: u32_at(28) as i32,
            default: u32_at(32) as i32,
        }
    }
}

const V4L2_EVENT_CTRL: u32 = 3;
const V4L2_EVENT_CTRL_CH_VALUE: u32 = 0x0001;
const V4L2_EVENT_CTRL_CH_FLAGS: u32 = 0x0002;
const V4L2_EVENT_CTRL_CH_RANGE: u32 = 0x0004;

const VIDIOC_DQEVENT: libc::c_ulong = ior::<v4l2_event>(b'V', 89);
const VIDIOC_SUBSCRIBE_EVENT: libc::c_ulong = iow::<v4l2_event_subscription>(b'V', 90);

#[repr(C)]
#[allow(non_camel_case_types)]
struct v4l2_event_subscription {
    type_: u32,
    id: u32,
    flags: u32,
    reserved: [u32; 5],
}

/// `struct v4l2_event`.
#[repr(C)]
#[derive(Default)]
#[allow(non_camel_case_types)]
struct v4l2_event {
    type_: u32,
    u: EventPayload,
    pending: u32,
    sequence: u32,
    timestamp: Timespec,
    id: u32,
    reserved: [u32; 8],
}

/// The event's payload: a union of 64 bytes, which includes 64-bit fields and
/// so is 8-byte aligned.
#[repr(C, align(8))]
struct EventPayload([u8; 64]);

impl Default for EventPayload {
    fn default() -> EventPayload {
        EventPayload([0; 64])
    }
}

#[repr(C)]
#[derive(Default)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_match_the_kernel() {
        // From <linux/videodev2.h> on x86_64 and aarch64.
        assert_eq!(size_of::<v4l2_event>(), 136);
        assert_eq!(std::mem::offset_of!(v4l2_event, u), 8);
        assert_eq!(std::mem::offset_of!(v4l2_event, id), 96);
        assert_eq!(VIDIOC_DQEVENT, 0x8088_5659);
        assert_eq!(VIDIOC_SUBSCRIBE_EVENT, 0x4020_565a);
    }

    #[test]
    fn reads_the_control_payload() {
        let mut bytes = [0u8; 64];
        bytes[0..4].copy_from_slice(&(V4L2_EVENT_CTRL_CH_VALUE).to_ne_bytes());
        bytes[8..12].copy_from_slice(&129i32.to_ne_bytes());
        bytes[20..24].copy_from_slice(&0i32.to_ne_bytes());
        bytes[24..28].copy_from_slice(&255i32.to_ne_bytes());
        bytes[32..36].copy_from_slice(&128i32.to_ne_bytes());
        let event = ControlEvent::from_payload(0x0098_0900, &bytes);
        assert!(event.value_changed());
        assert!(!event.flags_changed());
        assert_eq!(event.value, 129);
        assert_eq!(event.maximum, 255);
        assert_eq!(event.default, 128);
    }
}
