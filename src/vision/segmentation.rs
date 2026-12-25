//! Person segmentation with PP-HumanSeg (PaddlePaddle, Apache-2.0), as
//! converted to ONNX for OpenCV's model zoo
//! (`human_segmentation_pphumanseg_2023mar.onnx`). It takes a 192×192 RGB
//! picture scaled to -1 to 1, and gives background and person scores for
//! each pixel.

use anyhow::{Context, Result, ensure};
use tract_onnx::prelude::*;

use crate::decode::Frame;

/// The model file's name, as `vision::model_path` looks for it.
pub const MODEL: &str = "pphumanseg.onnx";

/// The model's input and output size.
pub const SIZE: usize = 192;

/// How likely each pixel is to be part of a person, from 0 to 255, at
/// `SIZE`×`SIZE`, row by row from the top left. The model scores the
/// background at about a third, so treat only values well above the middle
/// as a person.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub values: Vec<u8>,
}

pub struct Segmenter {
    model: Arc<TypedRunnableModel>,
}

impl Segmenter {
    /// Loads and optimises the model, which takes a moment.
    pub fn load() -> Result<Segmenter> {
        let path = super::model_path(MODEL)?;
        let model = tract_onnx::onnx()
            .model_for_path(&path)
            .with_context(|| format!("couldn't read {}", path.display()))?
            .with_input_fact(0, f32::fact([1, 3, SIZE, SIZE]).into())?
            .into_optimized()?
            .into_runnable()
            .with_context(|| format!("couldn't prepare {}", path.display()))?;
        Ok(Segmenter { model })
    }

    /// Finds the people in an RGBA frame.
    pub fn segment(&self, frame: &Frame) -> Result<Mask> {
        let input = model_input(frame)?;
        let outputs = self.model.run(tvec!(input.into_tensor().into()))?;
        let scores = outputs[0].to_plain_array_view::<f32>()?;
        ensure!(
            scores.shape() == [1, 2, SIZE, SIZE],
            "the model gave scores of shape {:?}, not [1, 2, {SIZE}, {SIZE}]",
            scores.shape()
        );
        let mut values = Vec::with_capacity(SIZE * SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let background = scores[[0, 0, y, x]];
                let person = scores[[0, 1, y, x]];
                // The softmax of two scores is the logistic of their
                // difference.
                let probability: f32 = 1.0 / (1.0 + (background - person).exp());
                values.push((probability * 255.0).round() as u8);
            }
        }
        Ok(Mask { values })
    }
}

/// Shrinks an RGBA frame to the model's input: `SIZE`×`SIZE`, each pixel the
/// average of the source pixels it covers, as planes of red, green and blue
/// from -1 to 1.
fn model_input(frame: &Frame) -> Result<tract_ndarray::Array4<f32>> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    ensure!(
        width >= SIZE && height >= SIZE,
        "a {width}x{height} frame is smaller than the model's {SIZE}x{SIZE}"
    );
    ensure!(
        frame.pixels.len() == width * height * 4,
        "a {width}x{height} RGBA frame needs {} bytes, not {}",
        width * height * 4,
        frame.pixels.len()
    );
    let mut input = tract_ndarray::Array4::<f32>::zeros((1, 3, SIZE, SIZE));
    for out_y in 0..SIZE {
        let top = out_y * height / SIZE;
        let bottom = (out_y + 1) * height / SIZE;
        for out_x in 0..SIZE {
            let left = out_x * width / SIZE;
            let right = (out_x + 1) * width / SIZE;
            let mut sums = [0u32; 3];
            for y in top..bottom {
                let row = &frame.pixels[(y * width + left) * 4..(y * width + right) * 4];
                let (pixels, _) = row.as_chunks::<4>();
                for pixel in pixels {
                    for channel in 0..3 {
                        sums[channel] += u32::from(pixel[channel]);
                    }
                }
            }
            let count = ((bottom - top) * (right - left)) as f32;
            for (channel, sum) in sums.into_iter().enumerate() {
                let mean = sum as f32 / count / 255.0;
                input[[0, channel, out_y, out_x]] = (mean - 0.5) / 0.5;
            }
        }
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_frame(width: u32, height: u32, colour: [u8; 4]) -> Frame {
        Frame {
            width,
            height,
            pixels: colour.repeat((width * height) as usize),
        }
    }

    #[test]
    fn model_input_averages_and_scales() {
        let input = model_input(&flat_frame(384, 384, [255, 0, 128, 255])).unwrap();
        assert_eq!(input.shape(), [1, 3, SIZE, SIZE]);
        assert_eq!(input[[0, 0, 0, 0]], 1.0);
        assert_eq!(input[[0, 1, 100, 100]], -1.0);
        assert!(input[[0, 2, 191, 191]].abs() < 0.01);
    }

    #[test]
    fn model_input_refuses_a_small_frame() {
        assert!(model_input(&flat_frame(100, 100, [0; 4])).is_err());
    }

    /// Runs only where the model has been downloaded.
    #[test]
    fn segments_a_frame_when_the_model_is_there() {
        let segmenter = match Segmenter::load() {
            Ok(segmenter) => segmenter,
            Err(error) => {
                eprintln!("skipping: {error:#}");
                return;
            }
        };
        let mask = segmenter
            .segment(&flat_frame(640, 480, [128, 128, 128, 255]))
            .unwrap();
        assert_eq!(mask.values.len(), SIZE * SIZE);
    }
}
