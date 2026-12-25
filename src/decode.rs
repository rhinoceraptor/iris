//! Decoding camera frames to RGBA: MJPEG with zune-jpeg, and YUYV by hand.

use anyhow::{Context, Result, bail};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// An image as 8-bit RGBA, four bytes a pixel, rows packed with no padding.
#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

const RGBA: usize = 4;

/// Decodes one MJPEG frame into `frame`, reusing its buffer.
pub fn mjpeg(data: &[u8], frame: &mut Frame) -> Result<()> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder
        .decode_headers()
        .context("couldn't read an MJPEG frame's headers")?;
    // unwrap(): decode_headers succeeded, so the dimensions are known.
    let (width, height) = decoder.dimensions().unwrap();
    frame.width = width as u32;
    frame.height = height as u32;
    frame.pixels.resize(width * height * RGBA, 0);
    decoder
        .decode_into(&mut frame.pixels)
        .context("couldn't decode an MJPEG frame")
}

/// Converts one YUYV (YUY2) frame into `frame`, reusing its buffer. Uses
/// BT.601 with limited range, which is what UVC cameras send.
pub fn yuyv(data: &[u8], width: u32, height: u32, frame: &mut Frame) -> Result<()> {
    // Two pixels share four bytes: Y0 U Y1 V.
    const BYTES_PER_PAIR: usize = 4;
    let pixels = width as usize * height as usize;
    if !width.is_multiple_of(2) || data.len() < pixels * 2 {
        bail!(
            "a {width}x{height} YUYV frame needs {} bytes, but this one has {}",
            pixels * 2,
            data.len()
        );
    }
    frame.width = width;
    frame.height = height;
    frame.pixels.resize(pixels * RGBA, 0);
    let (input, _) = data[..pixels * 2].as_chunks::<BYTES_PER_PAIR>();
    let (output, _) = frame.pixels.as_chunks_mut::<{ RGBA * 2 }>();
    for (yuyv, out) in input.iter().zip(output) {
        let u = i32::from(yuyv[1]) - 128;
        let v = i32::from(yuyv[3]) - 128;
        out[..RGBA].copy_from_slice(&ycbcr_to_rgba(yuyv[0], u, v));
        out[RGBA..].copy_from_slice(&ycbcr_to_rgba(yuyv[2], u, v));
    }
    Ok(())
}

/// Converts an RGBA frame to YUY2 (BT.601, limited range), writing into
/// `out`. Each pair of pixels shares the average of their chroma. The width
/// must be even.
pub fn rgba_to_yuyv(frame: &Frame, out: &mut Vec<u8>) {
    let pixels = frame.width as usize * frame.height as usize;
    out.resize(pixels * 2, 0);
    let (input, _) = frame.pixels.as_chunks::<{ RGBA * 2 }>();
    let (output, _) = out.as_chunks_mut::<4>();
    for (pair, yuyv) in input.iter().zip(output) {
        let (y0, u0, v0) = rgb_to_ycbcr(pair[0], pair[1], pair[2]);
        let (y1, u1, v1) = rgb_to_ycbcr(pair[4], pair[5], pair[6]);
        *yuyv = [y0, ((u0 + u1 + 1) / 2) as u8, y1, ((v0 + v1 + 1) / 2) as u8];
    }
}

/// RGB to BT.601 limited range, in fixed point with 8 fractional bits.
/// Returns Y as a byte, and Cb and Cr unclamped for averaging.
fn rgb_to_ycbcr(r: u8, g: u8, b: u8) -> (u8, i32, i32) {
    let r = i32::from(r);
    let g = i32::from(g);
    let b = i32::from(b);
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let cb = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let cr = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (clamp(y), cb.clamp(0, 255), cr.clamp(0, 255))
}

/// BT.601 limited range to RGB, in fixed point with 8 fractional bits.
fn ycbcr_to_rgba(y: u8, u: i32, v: i32) -> [u8; 4] {
    let c = (i32::from(y) - 16) * 298;
    let r = (c + 409 * v + 128) >> 8;
    let g = (c - 100 * u - 208 * v + 128) >> 8;
    let b = (c + 516 * u + 128) >> 8;
    [clamp(r), clamp(g), clamp(b), 255]
}

fn clamp(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuyv_black_white_and_red() {
        // Black and white share one pair, neutral chroma; then two red pixels.
        let data = [16, 128, 235, 128, 81, 90, 81, 240];
        let mut frame = Frame::default();
        yuyv(&data, 4, 1, &mut frame).unwrap();
        assert_eq!(&frame.pixels[0..4], &[0, 0, 0, 255]);
        assert_eq!(&frame.pixels[4..8], &[255, 255, 255, 255]);
        let red = &frame.pixels[8..12];
        assert!(red[0] > 250 && red[1] < 5 && red[2] < 5, "{red:?}");
    }

    #[test]
    fn rgba_to_yuyv_and_back_is_close() {
        let mut frame = Frame {
            width: 4,
            height: 1,
            pixels: vec![
                0, 0, 0, 255, 255, 255, 255, 255, 250, 10, 10, 255, 250, 10, 10, 255,
            ],
        };
        let mut yuyv_bytes = Vec::new();
        rgba_to_yuyv(&frame, &mut yuyv_bytes);
        assert_eq!(yuyv_bytes.len(), 8);
        let original = frame.pixels.clone();
        yuyv(&yuyv_bytes, 4, 1, &mut frame).unwrap();
        // Black and white share chroma, so only compare their brightness;
        // the red pair should come back close to red.
        assert!(frame.pixels[0] < 10 && frame.pixels[4] > 245);
        for (got, want) in frame.pixels[8..].iter().zip(&original[8..]) {
            assert!(got.abs_diff(*want) <= 6, "{:?}", &frame.pixels[8..]);
        }
    }

    #[test]
    fn yuyv_refuses_a_short_frame() {
        let mut frame = Frame::default();
        assert!(yuyv(&[0; 6], 2, 2, &mut frame).is_err());
    }

    #[test]
    fn mjpeg_decodes_a_422_jpeg() {
        let data = std::fs::read("tests/fixtures/synthetic-320x240.jpg").unwrap();
        let mut frame = Frame::default();
        mjpeg(&data, &mut frame).unwrap();
        assert_eq!((frame.width, frame.height), (320, 240));
        assert_eq!(frame.pixels.len(), 320 * 240 * 4);
        let (pixels, _) = frame.pixels.as_chunks::<4>();
        assert!(pixels.iter().all(|pixel| pixel[3] == 255));
    }
}
