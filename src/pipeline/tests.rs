//! These run on whatever GPU wgpu finds, including a software one such as
//! lavapipe, and skip when there's none (as in the Nix build sandbox).

use super::*;
use crate::vision::segmentation::{self, Mask};

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

fn pipeline() -> Option<Pipeline> {
    match Pipeline::new() {
        Ok(pipeline) => Some(pipeline),
        Err(error) => {
            eprintln!("skipping: {error:#}");
            None
        }
    }
}

/// A 64x64 frame: red top left, green top right, blue bottom left, white
/// bottom right.
fn quadrants() -> Frame {
    let size = 64;
    let mut pixels = Vec::new();
    for y in 0..size {
        for x in 0..size {
            let colour = match (x < size / 2, y < size / 2) {
                (true, true) => RED,
                (false, true) => GREEN,
                (true, false) => BLUE,
                (false, false) => WHITE,
            };
            pixels.extend_from_slice(&colour);
        }
    }
    Frame {
        width: size,
        height: size,
        pixels,
    }
}

fn pixel(frame: &Frame, x: u32, y: u32) -> [u8; 4] {
    let start = ((y * frame.width + x) * 4) as usize;
    frame.pixels[start..start + 4].try_into().unwrap()
}

fn run(pipeline: &mut Pipeline, settings: Settings) -> Frame {
    let mut output = Frame::default();
    pipeline
        .process(&quadrants(), &settings, &mut output)
        .unwrap();
    output
}

#[test]
fn default_settings_change_nothing() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = run(&mut pipeline, Settings::default());
    let input = quadrants();
    assert_eq!((output.width, output.height), (64, 64));
    for (got, want) in output.pixels.iter().zip(&input.pixels) {
        assert!(got.abs_diff(*want) <= 1);
    }
}

#[test]
fn mirror_swaps_left_and_right() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = run(
        &mut pipeline,
        Settings {
            mirror: true,
            ..Default::default()
        },
    );
    assert_eq!(pixel(&output, 8, 8), GREEN);
    assert_eq!(pixel(&output, 56, 8), RED);
    assert_eq!(pixel(&output, 8, 56), WHITE);
}

#[test]
fn zoom_shows_the_part_around_the_centre() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = run(
        &mut pipeline,
        Settings {
            zoom: 2.0,
            center: [0.25, 0.75],
            ..Default::default()
        },
    );
    // The whole output is the bottom left quadrant.
    assert_eq!(pixel(&output, 4, 4), BLUE);
    assert_eq!(pixel(&output, 60, 60), BLUE);
}

#[test]
fn the_view_stays_inside_the_frame() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = run(
        &mut pipeline,
        Settings {
            zoom: 2.0,
            center: [1.0, 0.0],
            ..Default::default()
        },
    );
    // Asking for the top right corner as the centre shows the top right
    // quadrant, not half of it and half nothing.
    assert_eq!(pixel(&output, 4, 4), GREEN);
    assert_eq!(pixel(&output, 60, 60), GREEN);
}

#[test]
fn vertical_cuts_9_by_16_from_the_middle() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = run(
        &mut pipeline,
        Settings {
            aspect: Aspect::Vertical,
            ..Default::default()
        },
    );
    assert_eq!((output.width, output.height), (36, 64));
    // The middle of the source, so red and green meet in the middle.
    assert_eq!(pixel(&output, 2, 8), RED);
    assert_eq!(pixel(&output, 33, 8), GREEN);
}

#[test]
fn zero_saturation_is_grey() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = run(
        &mut pipeline,
        Settings {
            saturation: 0.0,
            ..Default::default()
        },
    );
    let [r, g, b, _] = pixel(&output, 8, 8);
    assert!(r == g && g == b, "{r} {g} {b}");
}

#[test]
fn output_size_for_vertical_is_even() {
    let settings = Settings {
        aspect: Aspect::Vertical,
        ..Default::default()
    };
    assert_eq!(settings.output_size(1920, 1080), (606, 1080));
    assert_eq!(settings.output_size(1280, 720), (404, 720));
}

#[test]
fn an_identity_lut_changes_nothing() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    pipeline.set_lut(Some(&lut::Lut::identity(17)));
    let output = run(&mut pipeline, Settings::default());
    let input = quadrants();
    for (got, want) in output.pixels.iter().zip(&input.pixels) {
        assert!(got.abs_diff(*want) <= 2, "{got} {want}");
    }
}

#[test]
fn a_lut_maps_colours() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    // Swaps red and blue.
    let mut lut = lut::Lut::identity(2);
    for entry in &mut lut.entries {
        entry.swap(0, 2);
    }
    pipeline.set_lut(Some(&lut));
    let output = run(&mut pipeline, Settings::default());
    assert_eq!(pixel(&output, 8, 8), BLUE);
    assert_eq!(pixel(&output, 8, 56), RED);
    assert_eq!(pixel(&output, 56, 8), GREEN);

    // And taking it away puts the colours back.
    pipeline.set_lut(None);
    let output = run(&mut pipeline, Settings::default());
    assert_eq!(pixel(&output, 8, 8), RED);
}

fn mask_of(value: u8) -> Mask {
    Mask {
        values: vec![value; segmentation::SIZE * segmentation::SIZE],
    }
}

fn blurred(pipeline: &mut Pipeline, mask: u8, strength: f32) -> Frame {
    pipeline.set_mask(Some(&mask_of(mask)));
    run(
        pipeline,
        Settings {
            background_blur: strength,
            ..Default::default()
        },
    )
}

#[test]
fn background_blur_keeps_people_sharp() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = blurred(&mut pipeline, 255, 1.0);
    assert_eq!(pixel(&output, 31, 8), RED);
    assert_eq!(pixel(&output, 32, 8), GREEN);
}

#[test]
fn background_blur_softens_the_background() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = blurred(&mut pipeline, 0, 1.0);
    // Either side of the edge between red and green is now a mix of both.
    let [red, green, _, _] = pixel(&output, 31, 8);
    assert!(red < 230 && green > 25, "{red} {green}");
    let [red, green, _, _] = pixel(&output, 32, 8);
    assert!(red > 25 && green < 230, "{red} {green}");
}

#[test]
fn background_blur_at_zero_changes_nothing() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    let output = blurred(&mut pipeline, 0, 0.0);
    assert_eq!(pixel(&output, 31, 8), RED);
}

#[test]
fn background_blur_needs_a_mask() {
    let Some(mut pipeline) = pipeline() else {
        return;
    };
    pipeline.set_mask(Some(&mask_of(0)));
    pipeline.set_mask(None);
    let output = run(
        &mut pipeline,
        Settings {
            background_blur: 1.0,
            ..Default::default()
        },
    );
    assert_eq!(pixel(&output, 31, 8), RED);
}
