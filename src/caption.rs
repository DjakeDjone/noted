//! Describes an image in a few words, with a 40 MB model that runs on this computer:
//! https://huggingface.co/cnmoro/nano-image-captioning, a ViT-tiny encoder and a BERT-tiny decoder.
//! The forward pass is written out here, so it needs no machine-learning library.

use gpui::{App, Task};
use std::{
    collections::HashMap,
    fs, io,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};

/// The commit the code below was written for.
const REVISION: &str = "06762b8fa81385b4286b3e3f46d9aa6fa740d4c3";
const FILES: [&str; 2] = ["model.safetensors", "vocab.txt"];
const SIZE: usize = 224;
const PATCH: usize = 16;
const ENCODER_HEADS: usize = 3;
const DECODER_HEADS: usize = 2;
const START: usize = 101; // [CLS]
const END: usize = 102; // [SEP]
const MAX_TOKENS: usize = 25;

static DOWNLOADING: AtomicBool = AtomicBool::new(false);

fn folder() -> PathBuf {
    crate::notes::drafts_folder().with_file_name("captioning")
}

pub fn downloaded() -> bool {
    FILES.iter().all(|file| folder().join(file).exists())
}

pub fn downloading() -> bool {
    DOWNLOADING.load(Relaxed)
}

/// Downloads the model in the background, unless that is already happening.
pub fn download(cx: &App) -> Option<Task<io::Result<()>>> {
    if DOWNLOADING.swap(true, Relaxed) {
        return None;
    }
    Some(cx.background_executor().spawn(async {
        let result = fetch();
        DOWNLOADING.store(false, Relaxed);
        result
    }))
}

// shortcut: downloads with the system's curl, not an HTTP library; add one if curl is missing somewhere.
fn fetch() -> io::Result<()> {
    let folder = folder();
    fs::create_dir_all(&folder)?;
    for file in FILES {
        let (path, part) = (folder.join(file), folder.join(format!("{file}.part")));
        let url = format!(
            "https://huggingface.co/cnmoro/nano-image-captioning/resolve/{REVISION}/{file}"
        );
        let output = Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--output",
            ])
            .arg(&part)
            .arg(url)
            .output()
            .map_err(|error| io::Error::other(format!("can't run curl: {error}")))?;
        if !output.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        // Only a complete file gets its real name.
        fs::rename(part, path)?;
    }
    Ok(())
}

/// A weight matrix stored as rows of inputs, one row per output, and a bias per output.
struct Linear {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

struct Norm {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

struct Attention {
    query: Linear,
    key: Linear,
    value: Linear,
    output: Linear,
}

/// Pre-norm, as in ViT.
struct EncoderLayer {
    before: Norm,
    attention: Attention,
    after: Norm,
    up: Linear,
    down: Linear,
}

/// Post-norm, as in BERT, with cross-attention to the image.
struct DecoderLayer {
    attention: Attention,
    attention_norm: Norm,
    cross: Attention,
    cross_norm: Norm,
    up: Linear,
    down: Linear,
    norm: Norm,
}

pub struct Model {
    patches: Linear,
    cls: Vec<f32>,
    image_positions: Vec<f32>,
    encoder: Vec<EncoderLayer>,
    encoder_norm: Norm,
    project: Linear,
    words: Vec<f32>,
    positions: Vec<f32>,
    token_type: Vec<f32>,
    embedding_norm: Norm,
    decoder: Vec<DecoderLayer>,
    transform: Linear,
    transform_norm: Norm,
    word_bias: Vec<f32>,
    vocab: Vec<String>,
}

impl Model {
    pub fn load() -> io::Result<Self> {
        let folder = folder();
        let mut t = Tensors(read_safetensors(&fs::read(folder.join(FILES[0]))?)?);
        let encoder = (0..12)
            .map(|ix| {
                let name = format!("encoder.encoder.layer.{ix}");
                Ok(EncoderLayer {
                    before: t.norm(&format!("{name}.layernorm_before"))?,
                    attention: t.attention(
                        &format!("{name}.attention.attention"),
                        &format!("{name}.attention.output.dense"),
                    )?,
                    after: t.norm(&format!("{name}.layernorm_after"))?,
                    up: t.linear(&format!("{name}.intermediate.dense"))?,
                    down: t.linear(&format!("{name}.output.dense"))?,
                })
            })
            .collect::<io::Result<_>>()?;
        let decoder = (0..2)
            .map(|ix| {
                let name = format!("decoder.bert.encoder.layer.{ix}");
                Ok(DecoderLayer {
                    attention: t.attention(
                        &format!("{name}.attention.self"),
                        &format!("{name}.attention.output.dense"),
                    )?,
                    attention_norm: t.norm(&format!("{name}.attention.output.LayerNorm"))?,
                    cross: t.attention(
                        &format!("{name}.crossattention.self"),
                        &format!("{name}.crossattention.output.dense"),
                    )?,
                    cross_norm: t.norm(&format!("{name}.crossattention.output.LayerNorm"))?,
                    up: t.linear(&format!("{name}.intermediate.dense"))?,
                    down: t.linear(&format!("{name}.output.dense"))?,
                    norm: t.norm(&format!("{name}.output.LayerNorm"))?,
                })
            })
            .collect::<io::Result<_>>()?;
        let embeddings = "decoder.bert.embeddings";
        Ok(Self {
            // The convolution's kernel is already rows of (channel, y, x), like the patches.
            patches: t.linear("encoder.embeddings.patch_embeddings.projection")?,
            cls: t.take("encoder.embeddings.cls_token")?,
            image_positions: t.take("encoder.embeddings.position_embeddings")?,
            encoder,
            encoder_norm: t.norm("encoder.layernorm")?,
            project: t.linear("enc_to_dec_proj")?,
            words: t.take(&format!("{embeddings}.word_embeddings.weight"))?,
            positions: t.take(&format!("{embeddings}.position_embeddings.weight"))?,
            token_type: t.take(&format!("{embeddings}.token_type_embeddings.weight"))?,
            embedding_norm: t.norm(&format!("{embeddings}.LayerNorm"))?,
            decoder,
            transform: t.linear("decoder.cls.predictions.transform.dense")?,
            transform_norm: t.norm("decoder.cls.predictions.transform.LayerNorm")?,
            word_bias: t.take("decoder.cls.predictions.bias")?,
            vocab: fs::read_to_string(folder.join(FILES[1]))?
                .lines()
                .map(str::to_string)
                .collect(),
        })
    }

    /// A short description of an encoded image (PNG, JPEG, …), in lower case.
    pub fn caption(&self, image: &[u8]) -> io::Result<String> {
        let image = image::load_from_memory(image).map_err(io::Error::other)?;
        let rgb = image
            .resize_exact(
                SIZE as u32,
                SIZE as u32,
                image::imageops::FilterType::Triangle,
            )
            .to_rgb8();
        // Channels first, each value scaled to -1..1.
        let mut pixels = vec![0.; 3 * SIZE * SIZE];
        for (ix, pixel) in rgb.pixels().enumerate() {
            for channel in 0..3 {
                pixels[channel * SIZE * SIZE + ix] = pixel[channel] as f32 / 127.5 - 1.;
            }
        }
        let image = self.encode(&pixels);
        let mut tokens = vec![START];
        while tokens.len() <= MAX_TOKENS {
            match self.next_token(&tokens, &image) {
                END => break,
                token => tokens.push(token),
            }
        }
        Ok(decode(tokens.iter().filter_map(|&token| {
            self.vocab.get(token).map(String::as_str)
        })))
    }

    fn encode(&self, pixels: &[f32]) -> Vec<f32> {
        let side = SIZE / PATCH;
        let mut patches = Vec::with_capacity(pixels.len());
        for (py, px, channel, y) in (0..side).flat_map(|py| {
            (0..side).flat_map(move |px| {
                (0..3).flat_map(move |channel| (0..PATCH).map(move |y| (py, px, channel, y)))
            })
        }) {
            let start = channel * SIZE * SIZE + (py * PATCH + y) * SIZE + px * PATCH;
            patches.extend_from_slice(&pixels[start..start + PATCH]);
        }
        let mut x = self.cls.clone();
        x.extend(self.patches.forward(&patches));
        add(&mut x, &self.image_positions);
        for layer in &self.encoder {
            let normed = norm(&x, &layer.before);
            add(
                &mut x,
                &layer
                    .attention
                    .forward(&normed, &normed, ENCODER_HEADS, false),
            );
            let hidden = layer
                .down
                .forward(&gelu(layer.up.forward(&norm(&x, &layer.after))));
            add(&mut x, &hidden);
        }
        self.project.forward(&norm(&x, &self.encoder_norm))
    }

    /// The likeliest token after `tokens` (greedy decoding).
    fn next_token(&self, tokens: &[usize], image: &[f32]) -> usize {
        let width = self.token_type.len() / 2;
        let mut x = Vec::with_capacity(tokens.len() * width);
        for (position, &token) in tokens.iter().enumerate() {
            let (word, place) = (
                &self.words[token * width..][..width],
                &self.positions[position * width..][..width],
            );
            x.extend((0..width).map(|ix| word[ix] + place[ix] + self.token_type[ix]));
        }
        x = norm(&x, &self.embedding_norm);
        for layer in &self.decoder {
            let attended = layer.attention.forward(&x, &x, DECODER_HEADS, true);
            add(&mut x, &attended);
            x = norm(&x, &layer.attention_norm);
            let crossed = layer.cross.forward(&x, image, DECODER_HEADS, false);
            add(&mut x, &crossed);
            x = norm(&x, &layer.cross_norm);
            let hidden = layer.down.forward(&gelu(layer.up.forward(&x)));
            add(&mut x, &hidden);
            x = norm(&x, &layer.norm);
        }
        let last = norm(
            &gelu(self.transform.forward(&x[x.len() - width..])),
            &self.transform_norm,
        );
        // The output layer shares its weights with the word embeddings.
        let scores = self
            .words
            .chunks_exact(width)
            .zip(&self.word_bias)
            .map(|(word, bias)| dot(&last, word) + bias);
        scores
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(END, |(token, _)| token)
    }
}

struct Tensors(HashMap<String, Vec<f32>>);

impl Tensors {
    fn take(&mut self, name: &str) -> io::Result<Vec<f32>> {
        self.0.remove(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("bad model file: no {name}"),
            )
        })
    }

    fn linear(&mut self, name: &str) -> io::Result<Linear> {
        Ok(Linear {
            weight: self.take(&format!("{name}.weight"))?,
            bias: self.take(&format!("{name}.bias"))?,
        })
    }

    fn norm(&mut self, name: &str) -> io::Result<Norm> {
        Ok(Norm {
            weight: self.take(&format!("{name}.weight"))?,
            bias: self.take(&format!("{name}.bias"))?,
        })
    }

    fn attention(&mut self, name: &str, output: &str) -> io::Result<Attention> {
        Ok(Attention {
            query: self.linear(&format!("{name}.query"))?,
            key: self.linear(&format!("{name}.key"))?,
            value: self.linear(&format!("{name}.value"))?,
            output: self.linear(output)?,
        })
    }
}

/// The float32 tensors of a `.safetensors` file, by name.
fn read_safetensors(bytes: &[u8]) -> io::Result<HashMap<String, Vec<f32>>> {
    let invalid = |what: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad model file: {what}"),
        )
    };
    let length = bytes.get(..8).ok_or_else(|| invalid("too short"))?;
    let length = u64::from_le_bytes(length.try_into().unwrap()) as usize;
    let header = bytes
        .get(8..8usize.saturating_add(length))
        .ok_or_else(|| invalid("too short"))?;
    let header: HashMap<String, serde_json::Value> = serde_json::from_slice(header)?;
    let data = &bytes[8 + length..];
    let mut tensors = HashMap::new();
    for (name, info) in header {
        let Some([start, end]) = info["data_offsets"].as_array().map(Vec::as_slice) else {
            continue;
        };
        if info["dtype"] != "F32" {
            return Err(invalid("not float32"));
        }
        let (Some(start), Some(end)) = (start.as_u64(), end.as_u64()) else {
            return Err(invalid("offsets"));
        };
        let raw = data
            .get(start as usize..end as usize)
            .ok_or_else(|| invalid("offsets"))?;
        tensors.insert(
            name,
            raw.chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect(),
        );
    }
    Ok(tensors)
}

impl Linear {
    /// `x` is rows of inputs; returns rows of outputs.
    fn forward(&self, x: &[f32]) -> Vec<f32> {
        let inputs = self.weight.len() / self.bias.len();
        let mut out = Vec::with_capacity(x.len() / inputs * self.bias.len());
        for row in x.chunks_exact(inputs) {
            out.extend(
                self.weight
                    .chunks_exact(inputs)
                    .zip(&self.bias)
                    .map(|(weights, bias)| bias + dot(row, weights)),
            );
        }
        out
    }
}

impl Attention {
    /// Each row of `x` attends to the rows of `context`; `causal` hides the rows after it.
    fn forward(&self, x: &[f32], context: &[f32], heads: usize, causal: bool) -> Vec<f32> {
        let (query, key, value) = (
            self.query.forward(x),
            self.key.forward(context),
            self.value.forward(context),
        );
        let width = self.query.bias.len();
        let size = width / heads;
        let scale = 1. / (size as f32).sqrt();
        let mut mixed = vec![0.; query.len()];
        for row in 0..query.len() / width {
            let visible = if causal { row + 1 } else { key.len() / width };
            for head in 0..heads {
                let at = |row: usize| row * width + head * size..row * width + head * size + size;
                let q = &query[at(row)];
                let mut scores: Vec<f32> = (0..visible)
                    .map(|other| dot(q, &key[at(other)]) * scale)
                    .collect();
                let max = scores.iter().copied().fold(f32::MIN, f32::max);
                scores
                    .iter_mut()
                    .for_each(|score| *score = (*score - max).exp());
                let total: f32 = scores.iter().sum();
                let out = &mut mixed[at(row)];
                for (other, score) in scores.iter().enumerate() {
                    for (out, value) in out.iter_mut().zip(&value[at(other)]) {
                        *out += score / total * value;
                    }
                }
            }
        }
        self.output.forward(&mixed)
    }
}

/// Eight running sums, so the compiler can use vector instructions.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0f32; 8];
    for (a, b) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for ix in 0..8 {
            sums[ix] += a[ix] * b[ix];
        }
    }
    let tail = a.len() / 8 * 8;
    sums.iter().sum::<f32>()
        + a[tail..]
            .iter()
            .zip(&b[tail..])
            .map(|(a, b)| a * b)
            .sum::<f32>()
}

fn add(x: &mut [f32], other: &[f32]) {
    x.iter_mut().zip(other).for_each(|(x, other)| *x += other);
}

fn norm(x: &[f32], norm: &Norm) -> Vec<f32> {
    let width = norm.weight.len();
    let mut out = Vec::with_capacity(x.len());
    for row in x.chunks_exact(width) {
        let mean = row.iter().sum::<f32>() / width as f32;
        let variance = row.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / width as f32;
        let scale = 1. / (variance + 1e-12).sqrt();
        out.extend(
            row.iter()
                .zip(&norm.weight)
                .zip(&norm.bias)
                .map(|((v, w), b)| (v - mean) * scale * w + b),
        );
    }
    out
}

fn gelu(mut x: Vec<f32>) -> Vec<f32> {
    x.iter_mut()
        .for_each(|v| *v *= 0.5 * (1. + erf(*v / std::f32::consts::SQRT_2)));
    x
}

/// Abramowitz and Stegun 7.1.26, within 1.5e-7; the standard library has no stable `erf`.
fn erf(x: f32) -> f32 {
    let t = 1. / (1. + 0.327_591_1 * x.abs());
    let poly = t
        * (0.254_829_6
            + t * (-0.284_496_74 + t * (1.421_413_7 + t * (-1.453_152 + t * 1.061_405_4))));
    (1. - poly * (-x * x).exp()).copysign(x)
}

/// Word pieces to text, as BERT's tokenizer does it.
fn decode<'a>(tokens: impl Iterator<Item = &'a str>) -> String {
    let words: Vec<_> = tokens
        .filter(|token| !(token.starts_with('[') && token.ends_with(']')))
        .collect();
    let mut text = words.join(" ").replace(" ##", "");
    for (from, to) in [
        (" .", "."),
        (" ,", ","),
        (" ?", "?"),
        (" !", "!"),
        (" ' ", "'"),
        (" n't", "n't"),
        (" 's", "'s"),
    ] {
        text = text.replace(from, to);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_word_pieces() {
        let tokens = [
            "[CLS]", "a", "dog", "is", "play", "##ing", "with", "a", "toy", ".",
        ];
        assert_eq!(decode(tokens.into_iter()), "a dog is playing with a toy.");
        assert!((erf(0.5) - 0.520_499_9).abs() < 1e-6 && (erf(-2.) + 0.995_322_3).abs() < 1e-6);
    }
}
