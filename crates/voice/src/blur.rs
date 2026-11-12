//! Camera background blur: PP-HumanSeg (from OpenCV Zoo, Apache 2.0; see
//! `models/LICENSE-pphumanseg.txt`) finds the person, and everything else
//! is blurred.

use std::sync::Arc;

use tract_onnx::prelude::*;

use crate::VoiceError;
use crate::video::VideoFrame;

/// The model's input and output size.
const SIZE: usize = 192;
/// The background is shrunk by this much, blurred, and stretched back.
const BLUR_SCALE: u32 = 8;

type Plan = Arc<TypedRunnableModel>;
/// The model's input: 3 channels of SIZE by SIZE, normalized.
type Input = Vec<f32>;

/// Runs the model on its own thread, since it takes longer than a frame;
/// frames are blurred with the newest mask it has made.
pub struct BackgroundBlur {
    inputs: std::sync::mpsc::SyncSender<Input>,
    /// How much each model pixel is the person, 0 to 1, smoothed over
    /// frames so the edge doesn't flicker; empty until the first is ready.
    mask: Arc<std::sync::Mutex<Vec<f32>>>,
}

impl BackgroundBlur {
    pub fn new() -> Result<Self, VoiceError> {
        let failed = |err: TractError| VoiceError::Capture(format!("background blur: {err}"));
        let bytes = include_bytes!("../models/human_segmentation_pphumanseg.onnx");
        let model = tract_onnx::onnx()
            .model_for_read(&mut &bytes[..])
            .and_then(|m| m.with_input_fact(0, f32::fact([1, 3, SIZE, SIZE]).into()))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(failed)?;
        let mask = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (inputs, received) = std::sync::mpsc::sync_channel::<Input>(1);
        let shared = mask.clone();
        std::thread::Builder::new()
            .name("crabcord-blur".into())
            .spawn(move || {
                for input in received {
                    match segment(&model, input) {
                        Ok(new) => smooth_into(&shared, new),
                        Err(err) => tracing::warn!("background blur: {err}"),
                    }
                }
            })
            .map_err(VoiceError::Thread)?;
        Ok(Self { inputs, mask })
    }

    /// Blurs everything but the person in `frame`, and hands the model
    /// this frame if it's free.
    pub fn apply(&mut self, frame: &mut VideoFrame) {
        if frame.width < BLUR_SCALE * 2 || frame.height < BLUR_SCALE * 2 {
            return;
        }
        // Busy with an earlier frame: this one isn't segmented.
        let _ = self.inputs.try_send(model_input(frame));
        let mask = self
            .mask
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if mask.len() != SIZE * SIZE {
            return;
        }
        let background = blurred(frame);
        let (width, height) = (frame.width as usize, frame.height as usize);
        for y in 0..height {
            let my = (y * SIZE / height).min(SIZE - 1);
            for x in 0..width {
                let mx = (x * SIZE / width).min(SIZE - 1);
                let person = mask[my * SIZE + mx];
                let offset = (y * width + x) * 4;
                for c in 0..3 {
                    let sharp = f32::from(frame.rgba[offset + c]);
                    let soft = f32::from(background[offset + c]);
                    frame.rgba[offset + c] = (sharp * person + soft * (1.0 - person)) as u8;
                }
            }
        }
    }
}

fn smooth_into(mask: &std::sync::Mutex<Vec<f32>>, new: Vec<f32>) {
    let mut mask = mask
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if mask.len() == new.len() {
        for (old, new) in mask.iter_mut().zip(&new) {
            *old = *old * 0.3 + new * 0.7;
        }
    } else {
        *mask = new;
    }
}

/// `frame` shrunk to the model's size, as normalized RGB planes.
fn model_input(frame: &VideoFrame) -> Input {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let mut input = vec![0f32; 3 * SIZE * SIZE];
    for y in 0..SIZE {
        let sy = y * height / SIZE;
        for x in 0..SIZE {
            let sx = x * width / SIZE;
            for c in 0..3 {
                let value = f32::from(frame.rgba[(sy * width + sx) * 4 + c]) / 255.0;
                input[c * SIZE * SIZE + y * SIZE + x] = (value - 0.5) / 0.5;
            }
        }
    }
    input
}

/// How much each of the model's pixels is the person.
fn segment(model: &Plan, input: Input) -> TractResult<Vec<f32>> {
    let input = tract_ndarray::Array4::from_shape_vec((1, 3, SIZE, SIZE), input)?;
    let output = model.run(tvec!(Tensor::from(input).into()))?;
    let scores = output[0].to_plain_array_view::<f32>()?;
    // Two scores per pixel, background then person: softmax them.
    Ok((0..SIZE * SIZE)
        .map(|i| {
            let (y, x) = (i / SIZE, i % SIZE);
            let (bg, fg) = (scores[[0, 0, y, x]], scores[[0, 1, y, x]]);
            1.0 / (1.0 + (bg - fg).exp())
        })
        .collect())
}

/// A heavily blurred copy of `frame`: shrunk, box-blurred and stretched.
fn blurred(frame: &VideoFrame) -> Vec<u8> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let scale = BLUR_SCALE as usize;
    let (sw, sh) = (width / scale, height / scale);
    // Average each block down.
    let mut small = vec![0f32; sw * sh * 3];
    for y in 0..sh * scale {
        for x in 0..sw * scale {
            let offset = (y * width + x) * 4;
            let cell = ((y / scale) * sw + x / scale) * 3;
            for c in 0..3 {
                small[cell + c] += f32::from(frame.rgba[offset + c]);
            }
        }
    }
    let area = (scale * scale) as f32;
    for value in &mut small {
        *value /= area;
    }
    // A 5x5 box blur on the small image, twice for a softer look.
    for _ in 0..2 {
        small = box_blur(&small, sw, sh, 2);
    }
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let sy = (y / scale).min(sh - 1);
        for x in 0..width {
            let sx = (x / scale).min(sw - 1);
            let cell = (sy * sw + sx) * 3;
            let offset = (y * width + x) * 4;
            for c in 0..3 {
                out[offset + c] = small[cell + c] as u8;
            }
            out[offset + 3] = 255;
        }
    }
    out
}

fn box_blur(image: &[f32], width: usize, height: usize, radius: usize) -> Vec<f32> {
    let mut out = vec![0f32; image.len()];
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0f32; 3];
            let mut count = 0f32;
            for ny in y.saturating_sub(radius)..(y + radius + 1).min(height) {
                for nx in x.saturating_sub(radius)..(x + radius + 1).min(width) {
                    let cell = (ny * width + nx) * 3;
                    for c in 0..3 {
                        sum[c] += image[cell + c];
                    }
                    count += 1.0;
                }
            }
            let cell = (y * width + x) * 3;
            for c in 0..3 {
                out[cell + c] = sum[c] / count;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::BackgroundBlur;
    use crate::video::VideoFrame;

    #[test]
    fn blurs_a_frame_once_the_mask_is_ready() {
        let mut blur = BackgroundBlur::new().expect("the model loads");
        let (width, height) = (320u32, 240u32);
        let checkerboard: Vec<u8> = (0..width * height)
            .flat_map(|i| {
                let checker = ((i % width) / 8 + (i / width) / 8) % 2 == 0;
                let v = if checker { 255 } else { 0 };
                [v, v, v, 255]
            })
            .collect();
        // The first frame goes out as it is, while the model looks at it.
        let mut first = VideoFrame {
            width,
            height,
            rgba: checkerboard.clone(),
        };
        blur.apply(&mut first);
        assert_eq!(first.rgba, checkerboard);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while blur.mask.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < deadline, "no mask");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut frame = VideoFrame {
            width,
            height,
            rgba: checkerboard,
        };
        blur.apply(&mut frame);
        assert_eq!(frame.rgba.len(), (width * height * 4) as usize);
        // A plain checkerboard has no person in it, so it's mostly softened.
        let mid = frame
            .rgba
            .iter()
            .step_by(4)
            .filter(|v| (40..216).contains(*v))
            .count();
        assert!(mid > (width * height / 2) as usize, "{mid}");
    }
}
