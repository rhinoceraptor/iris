//! Streaming video from a capture node, with memory-mapped buffers.
//!
//! This is the plain V4L2 capture loop: set a format, ask the driver for
//! buffers, map them, queue them all, start streaming, then take filled
//! buffers off the queue and give them back.

use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::ptr::NonNull;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use super::{VideoDevice, iow, iowr};

/// A V4L2 pixel format code, such as `MJPG`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelFormat(pub u32);

impl PixelFormat {
    pub const MJPEG: PixelFormat = PixelFormat::from_fourcc(*b"MJPG");
    pub const YUYV: PixelFormat = PixelFormat::from_fourcc(*b"YUYV");

    pub const fn from_fourcc(code: [u8; 4]) -> PixelFormat {
        PixelFormat(u32::from_le_bytes(code))
    }
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0.to_le_bytes() {
            let c = if byte.is_ascii_graphic() {
                byte as char
            } else {
                '?'
            };
            write!(f, "{c}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PixelFormat({self})")
    }
}

/// The format a stream runs in, as the driver settled it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub pixel_format: PixelFormat,
    pub width: u32,
    pub height: u32,
    /// The largest a frame can be, in bytes.
    pub size_image: u32,
}

/// A running stream on a capture node. Streaming stops when this is dropped.
pub struct Stream<'a> {
    device: &'a VideoDevice,
    format: Format,
    buffers: Vec<Mapping>,
}

/// How many buffers to ask the driver for. Enough that a slow reader doesn't
/// stall the camera; the driver may give us a different number.
const BUFFER_COUNT: u32 = 4;

impl<'a> Stream<'a> {
    /// Sets the format and starts streaming. The driver picks the nearest
    /// size it supports, so check `format()` for what it chose.
    ///
    /// Returns an error if the device doesn't support the pixel format, or if
    /// something else is streaming from it already (`EBUSY`).
    pub fn start(
        device: &'a VideoDevice,
        pixel_format: PixelFormat,
        width: u32,
        height: u32,
    ) -> Result<Stream<'a>> {
        let path = device.path().display();

        let mut format = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            fmt: FormatUnion {
                pix: v4l2_pix_format {
                    width,
                    height,
                    pixelformat: pixel_format.0,
                    field: V4L2_FIELD_ANY,
                    ..Default::default()
                },
            },
        };
        // SAFETY: VIDIOC_S_FMT takes a v4l2_format.
        unsafe { device.ioctl(VIDIOC_S_FMT, &mut format) }
            .with_context(|| format!("couldn't set the format on {path}"))?;
        // SAFETY: we asked for a video capture format, so the driver filled
        // in `pix`.
        let pix = unsafe { format.fmt.pix };
        let format = Format {
            pixel_format: PixelFormat(pix.pixelformat),
            width: pix.width,
            height: pix.height,
            size_image: pix.sizeimage,
        };
        if format.pixel_format != pixel_format {
            bail!(
                "{path} doesn't stream {pixel_format}; it offered {}",
                format.pixel_format
            );
        }

        let mut request = v4l2_requestbuffers {
            count: BUFFER_COUNT,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        // SAFETY: VIDIOC_REQBUFS takes a v4l2_requestbuffers.
        unsafe { device.ioctl(VIDIOC_REQBUFS, &mut request) }
            .with_context(|| format!("couldn't get buffers from {path}"))?;

        // From here on, dropping `stream` releases what we've set up.
        let mut stream = Stream {
            device,
            format,
            buffers: Vec::new(),
        };
        for index in 0..request.count {
            let mut buffer = v4l2_buffer::new(index);
            // SAFETY: VIDIOC_QUERYBUF takes a v4l2_buffer.
            unsafe { device.ioctl(VIDIOC_QUERYBUF, &mut buffer) }
                .with_context(|| format!("couldn't look up buffer {index} on {path}"))?;
            let mapping = Mapping::new(device, buffer.m_offset, buffer.length)
                .with_context(|| format!("couldn't map buffer {index} from {path}"))?;
            stream.buffers.push(mapping);
            stream
                .queue(index)
                .with_context(|| format!("couldn't queue buffer {index} on {path}"))?;
        }

        let mut buffer_type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        // SAFETY: VIDIOC_STREAMON takes the buffer type as an int.
        unsafe { device.ioctl(VIDIOC_STREAMON, &mut buffer_type) }
            .with_context(|| format!("couldn't start streaming from {path}"))?;
        Ok(stream)
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// Wait for a frame, then skip any backlog before decoding a live preview.
    pub fn latest_frame(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let Some(mut frame) = self.next_frame(timeout)? else {
            return Ok(None);
        };
        // Bound the drain even if new frames arrive as fast as we dequeue.
        for _ in 1..self.buffers.len() {
            let Some(newer) = self.next_frame(Duration::ZERO)? else {
                break;
            };
            frame = newer;
        }
        Ok(Some(frame))
    }

    /// Waits for the next frame, for at most `timeout`, and returns a copy of
    /// it. Returns `None` if no frame came in time: cameras can take a few
    /// seconds to send their first one.
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let path = self.device.path().display();
        let mut pollfd = libc::pollfd {
            fd: self.device.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        loop {
            // SAFETY: we pass one pollfd, and say so.
            let ready = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };
            if ready > 0 {
                break;
            }
            if ready == 0 {
                return Ok(None);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error)
                    .with_context(|| format!("couldn't wait for a frame from {path}"));
            }
        }

        let mut buffer = v4l2_buffer::new(0);
        // SAFETY: VIDIOC_DQBUF takes a v4l2_buffer.
        unsafe { self.device.ioctl(VIDIOC_DQBUF, &mut buffer) }
            .with_context(|| format!("couldn't take a frame from {path}"))?;
        let Some(mapping) = self.buffers.get(buffer.index as usize) else {
            bail!(
                "{path} returned buffer {}, which we never queued",
                buffer.index
            );
        };
        let used = (buffer.bytesused as usize).min(mapping.len);
        let frame = mapping.bytes()[..used].to_vec();
        self.queue(buffer.index)
            .with_context(|| format!("couldn't give buffer {} back to {path}", buffer.index))?;
        Ok(Some(frame))
    }

    fn queue(&self, index: u32) -> io::Result<()> {
        let mut buffer = v4l2_buffer::new(index);
        // SAFETY: VIDIOC_QBUF takes a v4l2_buffer.
        unsafe { self.device.ioctl(VIDIOC_QBUF, &mut buffer) }
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        // Errors here can't be reported, and closing the device would undo
        // all of this anyway.
        let mut buffer_type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        // SAFETY: VIDIOC_STREAMOFF takes the buffer type as an int.
        let _ = unsafe { self.device.ioctl(VIDIOC_STREAMOFF, &mut buffer_type) };
        // The buffers must be unmapped before the driver will free them.
        self.buffers.clear();
        let mut request = v4l2_requestbuffers {
            count: 0,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        // SAFETY: VIDIOC_REQBUFS takes a v4l2_requestbuffers.
        let _ = unsafe { self.device.ioctl(VIDIOC_REQBUFS, &mut request) };
    }
}

/// One buffer mapped into our memory. Unmapped when dropped.
struct Mapping {
    pointer: NonNull<u8>,
    len: usize,
}

impl Mapping {
    fn new(device: &VideoDevice, offset: u32, len: u32) -> io::Result<Mapping> {
        let len = len as usize;
        // SAFETY: we map a buffer the driver gave us, at the offset and length
        // it said, read only and shared, which is how V4L2 hands them out.
        let pointer = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                device.as_fd().as_raw_fd(),
                offset as libc::off_t,
            )
        };
        if pointer == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        // unwrap(): mmap returns MAP_FAILED on failure, never null.
        let pointer = NonNull::new(pointer.cast::<u8>()).unwrap();
        Ok(Mapping { pointer, len })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping is `len` bytes long and lives as long as `self`.
        unsafe { std::slice::from_raw_parts(self.pointer.as_ptr(), self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: we mapped exactly this range in `Mapping::new`.
        unsafe { libc::munmap(self.pointer.as_ptr().cast(), self.len) };
    }
}

const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const V4L2_MEMORY_MMAP: u32 = 1;
pub(super) const V4L2_FIELD_ANY: u32 = 0;

pub(super) const VIDIOC_S_FMT: libc::c_ulong = iowr::<v4l2_format>(b'V', 5);
const VIDIOC_REQBUFS: libc::c_ulong = iowr::<v4l2_requestbuffers>(b'V', 8);
const VIDIOC_QUERYBUF: libc::c_ulong = iowr::<v4l2_buffer>(b'V', 9);
const VIDIOC_QBUF: libc::c_ulong = iowr::<v4l2_buffer>(b'V', 15);
const VIDIOC_DQBUF: libc::c_ulong = iowr::<v4l2_buffer>(b'V', 17);
const VIDIOC_STREAMON: libc::c_ulong = iow::<libc::c_int>(b'V', 18);
const VIDIOC_STREAMOFF: libc::c_ulong = iow::<libc::c_int>(b'V', 19);

#[repr(C)]
#[allow(non_camel_case_types)]
pub(super) struct v4l2_format {
    pub(super) type_: u32,
    pub(super) fmt: FormatUnion,
}

/// The format union in `struct v4l2_format`: 200 bytes, 8-byte aligned
/// because some of its members hold pointers. We only use `pix`.
#[repr(C, align(8))]
pub(super) union FormatUnion {
    pub(super) pix: v4l2_pix_format,
    // Never read: it's here to give the union the kernel's size.
    #[allow(dead_code)]
    raw: [u8; 200],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(non_camel_case_types)]
pub(super) struct v4l2_pix_format {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixelformat: u32,
    pub(super) field: u32,
    pub(super) bytesperline: u32,
    pub(super) sizeimage: u32,
    pub(super) colorspace: u32,
    pub(super) priv_: u32,
    pub(super) flags: u32,
    pub(super) ycbcr_enc: u32,
    pub(super) quantization: u32,
    pub(super) xfer_func: u32,
}

#[repr(C)]
#[derive(Default)]
#[allow(non_camel_case_types)]
struct v4l2_requestbuffers {
    count: u32,
    type_: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

/// `struct v4l2_buffer`, for single-planar, memory-mapped capture.
#[repr(C)]
#[allow(non_camel_case_types)]
struct v4l2_buffer {
    index: u32,
    type_: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: [i64; 2],
    timecode: [u32; 4],
    sequence: u32,
    memory: u32,
    /// The first half of the `m` union, which holds the buffer's offset for
    /// mmap. The union is 8 bytes; on little-endian machines (x86_64 and
    /// aarch64) the 32-bit offset comes first.
    m_offset: u32,
    m_rest: u32,
    length: u32,
    reserved2: u32,
    request_fd: u32,
}

impl v4l2_buffer {
    fn new(index: u32) -> v4l2_buffer {
        v4l2_buffer {
            index,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            bytesused: 0,
            flags: 0,
            field: 0,
            timestamp: [0; 2],
            timecode: [0; 4],
            sequence: 0,
            memory: V4L2_MEMORY_MMAP,
            m_offset: 0,
            m_rest: 0,
            length: 0,
            reserved2: 0,
            request_fd: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn layouts_match_the_kernel() {
        // From <linux/videodev2.h> on x86_64 and aarch64.
        assert_eq!(size_of::<v4l2_format>(), 208);
        assert_eq!(offset_of!(v4l2_format, fmt), 8);
        assert_eq!(size_of::<v4l2_pix_format>(), 48);
        assert_eq!(size_of::<v4l2_requestbuffers>(), 20);
        assert_eq!(size_of::<v4l2_buffer>(), 88);
        assert_eq!(offset_of!(v4l2_buffer, timestamp), 24);
        assert_eq!(offset_of!(v4l2_buffer, sequence), 56);
        assert_eq!(offset_of!(v4l2_buffer, m_offset), 64);
        assert_eq!(offset_of!(v4l2_buffer, length), 72);

        assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
        assert_eq!(VIDIOC_REQBUFS, 0xc014_5608);
        assert_eq!(VIDIOC_QUERYBUF, 0xc058_5609);
        assert_eq!(VIDIOC_QBUF, 0xc058_560f);
        assert_eq!(VIDIOC_DQBUF, 0xc058_5611);
        assert_eq!(VIDIOC_STREAMON, 0x4004_5612);
        assert_eq!(VIDIOC_STREAMOFF, 0x4004_5613);
    }

    #[test]
    fn pixel_format_reads_as_its_fourcc() {
        assert_eq!(PixelFormat::MJPEG.to_string(), "MJPG");
        assert_eq!(PixelFormat::MJPEG.0, 0x4750_4a4d);
    }
}
