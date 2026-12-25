//! Requests to a camera's UVC extension units, through the uvcvideo driver's
//! `UVCIOC_CTRL_QUERY` ioctl on the camera's video node.
//!
//! Reads are public, for probing. Writes are only for `crate::backend`, which
//! knows which selectors are safe to write and what they take.

use std::io;

use super::v4l2::{VideoDevice, iowr};

/// A read request for one of an extension unit control's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Get {
    Current,
    Minimum,
    Maximum,
    Resolution,
    Default,
}

impl Get {
    fn request(self) -> u8 {
        match self {
            Get::Current => UVC_GET_CUR,
            Get::Minimum => UVC_GET_MIN,
            Get::Maximum => UVC_GET_MAX,
            Get::Resolution => UVC_GET_RES,
            Get::Default => UVC_GET_DEF,
        }
    }
}

/// What an extension unit control supports, from its `GET_INFO` byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info(pub u8);

impl Info {
    pub fn supports_get(self) -> bool {
        self.0 & 0x01 != 0
    }

    pub fn supports_set(self) -> bool {
        self.0 & 0x02 != 0
    }

    /// The control is disabled because an automatic mode is on.
    pub fn disabled_by_auto_mode(self) -> bool {
        self.0 & 0x04 != 0
    }

    /// The camera may change the value on its own, and says so on the
    /// interrupt endpoint.
    pub fn autoupdate(self) -> bool {
        self.0 & 0x08 != 0
    }

    /// The camera finishes a SET later and reports it on the interrupt
    /// endpoint.
    pub fn asynchronous(self) -> bool {
        self.0 & 0x10 != 0
    }
}

impl VideoDevice {
    /// Sends `GET_INFO` for an extension unit control.
    ///
    /// The driver only knows the selectors set in the unit's `bmControls`, and
    /// returns `ENOENT` for any other.
    pub fn xu_info(&self, unit: u8, selector: u8) -> io::Result<Info> {
        let mut data = [0u8; 1];
        self.xu_query(unit, selector, UVC_GET_INFO, &mut data)?;
        Ok(Info(data[0]))
    }

    /// Sends `GET_LEN` for an extension unit control: the size of its value in
    /// bytes.
    pub fn xu_len(&self, unit: u8, selector: u8) -> io::Result<u16> {
        let mut data = [0u8; 2];
        self.xu_query(unit, selector, UVC_GET_LEN, &mut data)?;
        Ok(u16::from_le_bytes(data))
    }

    /// Reads one of an extension unit control's values. `len` must be the
    /// control's length from `xu_len`, or the driver returns `ENOBUFS`.
    pub fn xu_get(&self, unit: u8, selector: u8, get: Get, len: u16) -> io::Result<Vec<u8>> {
        let mut data = vec![0u8; len as usize];
        self.xu_query(unit, selector, get.request(), &mut data)?;
        Ok(data)
    }

    /// Sends `SET_CUR` to an extension unit control. Only `crate::backend`
    /// should call this, after checking the selector against its tables.
    pub(crate) fn xu_set(&self, unit: u8, selector: u8, data: &[u8]) -> io::Result<()> {
        let mut data = data.to_vec();
        self.xu_query(unit, selector, UVC_SET_CUR, &mut data)
    }

    fn xu_query(&self, unit: u8, selector: u8, query: u8, data: &mut [u8]) -> io::Result<()> {
        let Ok(size) = u16::try_from(data.len()) else {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        };
        let mut request = uvc_xu_control_query {
            unit,
            selector,
            query,
            size,
            data: data.as_mut_ptr(),
        };
        // SAFETY: UVCIOC_CTRL_QUERY takes a uvc_xu_control_query, and the
        // driver writes at most `size` bytes to `data`, which is that long.
        unsafe { self.ioctl(UVCIOC_CTRL_QUERY, &mut request) }
    }
}

const UVC_SET_CUR: u8 = 0x01;
const UVC_GET_CUR: u8 = 0x81;
const UVC_GET_MIN: u8 = 0x82;
const UVC_GET_MAX: u8 = 0x83;
const UVC_GET_RES: u8 = 0x84;
const UVC_GET_LEN: u8 = 0x85;
const UVC_GET_INFO: u8 = 0x86;
const UVC_GET_DEF: u8 = 0x87;

const UVCIOC_CTRL_QUERY: libc::c_ulong = iowr::<uvc_xu_control_query>(b'u', 0x21);

/// `struct uvc_xu_control_query` from `<linux/uvcvideo.h>`.
#[repr(C)]
#[allow(non_camel_case_types)]
struct uvc_xu_control_query {
    unit: u8,
    selector: u8,
    query: u8,
    size: u16,
    data: *mut u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_query_number_matches_the_kernel() {
        // UVCIOC_CTRL_QUERY from <linux/uvcvideo.h> on 64-bit platforms.
        assert_eq!(UVCIOC_CTRL_QUERY, 0xc010_7521);
    }
}
