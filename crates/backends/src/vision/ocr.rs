//! manga-ocr: a vision encoder with a character-level Japanese decoder. It
//! reads vertical and horizontal text and skips furigana, so crops are passed
//! upright as they are.

use std::path::Path;

use image::{imageops, RgbImage};

use super::{chw, resize_rgb};
use crate::{
    onnx::{Device, OnnxModel, Tensor, VisionModel},
    BackendError, Result,
};

const SIZE: u32 = 224;
const START: i64 = 2;
const END: i64 = 3;
const FIRST_REAL_TOKEN: i64 = 5;
const MAX_LEN: usize = 300;

pub struct MangaOcr {
    encoder: OnnxModel,
    decoder: OnnxModel,
    vocab: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Reading {
    pub text: String,
    /// Geometric mean of the chosen characters' probabilities.
    pub confidence: f32,
}

impl MangaOcr {
    pub fn load(dir: &Path, device: Device) -> Result<Self> {
        let vocab: Vec<String> =
            std::fs::read_to_string(dir.join("vocab.txt"))?.lines().map(|l| l.trim_end().to_string()).collect();
        if vocab.len() < 1000 || vocab[START as usize] != "[CLS]" {
            return Err(BackendError::Other("the manga-ocr vocabulary file is not the expected one".into()));
        }
        Ok(Self {
            encoder: OnnxModel::open(dir.join("encoder_model.onnx"), device)?,
            // The decoder runs once per character on inputs that grow each
            // step, which is faster on the CPU than recompiling for a GPU.
            decoder: OnnxModel::open(dir.join("decoder_model.onnx"), Device::Cpu)?,
            vocab,
        })
    }

    pub fn read(&self, crop: &RgbImage) -> Result<Reading> {
        // The model was trained on grey images.
        let g = imageops::grayscale(crop);
        let rgb = RgbImage::from_fn(g.width(), g.height(), |x, y| image::Rgb([g.get_pixel(x, y)[0]; 3]));
        let side = SIZE as usize;
        let x = chw(&resize_rgb(&rgb, SIZE, SIZE), 0.5, 0.5);
        let hidden = self
            .encoder
            .infer(vec![("pixel_values", Tensor::F32(vec![1, 3, side, side], x))])?
            .into_iter()
            .next()
            .ok_or_else(|| BackendError::Other("the OCR encoder returned nothing".into()))?;

        let mut ids = vec![START];
        let mut logp = 0f32;
        while ids.len() < MAX_LEN {
            let out = self.decoder.infer(vec![
                ("input_ids", Tensor::I64(vec![1, ids.len()], ids.clone())),
                ("encoder_hidden_states", hidden.clone()),
            ])?;
            let (shape, logits) = out.into_iter().next().expect("decoder output").f32()?;
            let last = &logits[logits.len() - shape[2]..];
            let max = last.iter().copied().fold(f32::MIN, f32::max);
            let sum: f32 = last.iter().map(|v| (v - max).exp()).sum();
            let banned = repeats(&ids);
            let (best, score) = last
                .iter()
                .enumerate()
                .filter(|(i, _)| !banned.contains(&(*i as i64)))
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, v)| (i as i64, *v))
                .expect("vocabulary is not empty");
            logp += score - max - sum.ln();
            ids.push(best);
            if best == END {
                break;
            }
        }
        let text: String = ids
            .iter()
            .filter(|i| **i >= FIRST_REAL_TOKEN)
            .filter_map(|i| self.vocab.get(*i as usize))
            .map(|t| t.strip_prefix("##").unwrap_or(t))
            .collect();
        Ok(Reading { text: tidy(&text), confidence: (logp / (ids.len() - 1).max(1) as f32).exp() })
    }
}

/// Tokens that would repeat a three-token sequence, which is how the decoder
/// gets stuck on drawn-out sounds.
fn repeats(ids: &[i64]) -> Vec<i64> {
    let Some(tail) = ids.len().checked_sub(2).map(|n| &ids[n..]) else { return vec![] };
    ids.windows(3).filter(|w| &w[..2] == tail).map(|w| w[2]).collect()
}

/// Removes spaces, writes every run of dots as one ellipsis and uses
/// full-width ASCII. A single dot between words (ジョン・スミス) is kept.
fn tidy(s: &str) -> String {
    let chars: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    let is_dot = |c: char| matches!(c, '.' | '・' | '．' | '…' | '‥');
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let run = chars[i..].iter().take_while(|c| is_dot(**c)).count();
        if run == 1 && !matches!(chars[i], '…' | '‥') {
            out.push(if chars[i] == '・' { '・' } else { '．' });
        } else if run > 0 {
            out.push('…');
        } else {
            out.push(match chars[i] {
                c @ '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
                c => c,
            });
        }
        i += run.max(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_normalises_punctuation() {
        assert_eq!(tidy("えっ . . . 本当 ?"), "えっ…本当？");
        assert_eq!(tidy("ジョン・スミス"), "ジョン・スミス");
        assert_eq!(tidy("ABC12……"), "ＡＢＣ１２…");
    }

    #[test]
    fn third_repeat_is_banned() {
        assert_eq!(repeats(&[2, 10, 11, 12, 10, 11]), vec![12]);
        assert!(repeats(&[2]).is_empty());
    }
}
