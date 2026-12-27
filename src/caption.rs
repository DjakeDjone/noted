//! Describes an image in one line with LFM2.5-VL-1.6B (https://huggingface.co/LiquidAI/LFM2.5-VL-1.6B-GGUF):
//! 1.3 GB, run on this computer by llama.cpp, about 2 s per image. It reads the text in screenshots and diagrams,
//! which the 22 MB Mirage before it never did; larger models were slower and ignored the length asked for.

use futures::{FutureExt, future::Shared};
use gpui::{App, Global, Task};
use image::{DynamicImage, RgbImage, imageops::FilterType};
use llama_cpp_2::{
    context::params::LlamaContextParams,
    llama_batch::LlamaBatch,
    model::{LlamaChatMessage, LlamaModel, params::LlamaModelParams},
    mtmd::{MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText, mtmd_default_marker},
    sampling::LlamaSampler,
};
use std::{
    fs, io,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, PoisonError},
};

/// The commit of https://huggingface.co/LiquidAI/LFM2.5-VL-1.6B-GGUF the code below was written for.
const REVISION: &str = "36fc16bc95133424921bcc3da009e83b2f23ffb5";
/// The language model and its image encoder, with their sizes in bytes.
const FILES: [(&str, u64); 2] =
    [("LFM2.5-VL-1.6B-Q4_0.gguf", 695_752_480), ("mmproj-LFM2.5-VL-1.6b-Q8_0.gguf", 583_109_888)];
pub const SIZE: &str = "1.3 GB";
/// Images are shrunk to fit this square first: on notes' screenshots that is 3 to 8 times faster than full size,
/// with nearly the same captions.
const SIDE: u32 = 768;
/// A shrunk image takes at most about 350 tokens.
const CONTEXT: u32 = 2048;
const MAX_TOKENS: usize = 48;
const PROMPT: &str = "Write alt text for this image: one line, at most 15 words. Say what kind of image it is and \
                      what it shows; for a screenshot, what the text or program is about. No preamble.";

fn folder() -> PathBuf {
    crate::notes::drafts_folder().with_file_name("captioning")
}

pub fn downloaded() -> bool {
    FILES.iter().all(|(file, _)| path(file).exists())
}

fn path(file: &str) -> PathBuf {
    folder().join(local(REVISION, file))
}

/// Gives the files of versions up to 0.2.0 their new names.
pub fn adopt() {
    FILES.iter().for_each(|(file, bytes)| adopt_file(&folder(), REVISION, file, *bytes));
}

/// What a model file is called on this computer. With the revision in it, a new model never passes for an old one,
/// nor continues its download.
pub fn local(revision: &str, file: &str) -> String {
    format!("{}-{file}", &revision[..8])
}

/// Renames a file that was downloaded before names had the revision.
// shortcut: takes it for this revision's, so remove this when `REVISION` changes.
pub fn adopt_file(folder: &Path, revision: &str, file: &str, bytes: u64) {
    let (old, new) = (folder.join(file), folder.join(local(revision, file)));
    if !new.exists() && fs::metadata(&old).is_ok_and(|metadata| metadata.len() == bytes) {
        fs::rename(old, new).ok();
    }
}

pub type Download = Shared<Task<Result<(), String>>>;
struct Downloading(Download);
impl Global for Downloading {}

/// The model download: done at once if the model is here, else the one running, else a new one.
pub fn download(cx: &mut App) -> Download {
    if downloaded() {
        return Task::ready(Ok(())).shared();
    }
    if let Some(Downloading(task)) = cx.try_global::<Downloading>()
        && !matches!(task.peek(), Some(Err(_)))
    {
        return task.clone();
    }
    let task = cx.background_executor().spawn(async { download_model().map_err(|error| error.to_string()) }).shared();
    cx.set_global(Downloading(task.clone()));
    task
}

/// How far the running download is, from 0 to 1.
pub fn progress(cx: &App) -> Option<f32> {
    cx.try_global::<Downloading>().filter(|Downloading(task)| task.peek().is_none())?;
    let size = |path: PathBuf| fs::metadata(path).map_or(0, |metadata| metadata.len());
    let done: u64 = FILES.iter().map(|(file, bytes)| size(path(file)).max(size(path(&format!("{file}.part")))).min(*bytes)).sum();
    let total: u64 = FILES.iter().map(|(_, bytes)| bytes).sum();
    Some(done as f32 / total as f32)
}

fn download_model() -> io::Result<()> {
    for (file, bytes) in FILES {
        let url = format!("https://huggingface.co/LiquidAI/LFM2.5-VL-1.6B-GGUF/resolve/{REVISION}/{file}");
        fetch(&folder(), REVISION, file, bytes, &url)?;
    }
    Ok(())
}

/// Downloads `url`, a file of `bytes`, to `folder` unless it's there, resuming a partial download. Then deletes the
/// file's other revisions.
// shortcut: downloads with the system's curl, not an HTTP library; add one if curl is missing somewhere.
pub fn fetch(folder: &Path, revision: &str, file: &str, bytes: u64, url: &str) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let name = local(revision, file);
    let part = folder.join(format!("{name}.part"));
    // Another Noted that downloads it too would write into the same file: wait, then see whether it's done.
    let lock = fs::OpenOptions::new().create(true).append(true).open(&part)?;
    lock.lock()?;
    if folder.join(&name).exists() {
        fs::remove_file(part).ok();
        return Ok(());
    }
    let size = || fs::metadata(&part).map_or(0, |metadata| metadata.len());
    if size() < bytes {
        let output = Command::new("curl")
            .args(["--fail", "--silent", "--show-error", "--location", "--continue-at", "-", "--output"])
            .arg(&part)
            .arg(url)
            .output()
            .map_err(|error| io::Error::other(format!("can't run curl: {error}")))?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
    }
    if size() != bytes {
        fs::remove_file(part).ok();
        return Err(io::Error::other("it came out damaged, try again"));
    }
    // Only a complete file gets its real name.
    fs::rename(part, folder.join(&name))?;
    for old in fs::read_dir(folder)?.flatten() {
        let old_name = old.file_name().to_string_lossy().into_owned();
        if old_name != name && old_name.trim_end_matches(".part").ends_with(file) {
            fs::remove_file(old.path()).ok();
        }
    }
    Ok(())
}

/// Describes an encoded image (PNG, JPEG, …) in one line. One image at a time; the model stays loaded (about
/// 1.5 GB) once used.
pub fn describe(image: &[u8]) -> io::Result<String> {
    let rgb = shrink(image::load_from_memory(image).map_err(io::Error::other)?);
    let backend = crate::complete::backend().ok_or_else(|| io::Error::other("can't start llama.cpp"))?;
    static LOADED: Mutex<Option<(LlamaModel, MtmdContext)>> = Mutex::new(None);
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    if loaded.is_none() {
        let threads = threads();
        let model = LlamaModel::load_from_file(backend, path(FILES[0].0), &LlamaModelParams::default())
            .map_err(io::Error::other)?;
        let params = MtmdContextParams { n_threads: threads, print_timings: false, ..MtmdContextParams::default() };
        let encoder = path(FILES[1].0);
        let encoder = MtmdContext::init_from_file(&encoder.to_string_lossy(), &model, &params).map_err(io::Error::other)?;
        *loaded = Some((model, encoder));
    }
    let Some((model, encoder)) = loaded.as_mut() else { unreachable!() };

    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(CONTEXT))
        .with_n_batch(CONTEXT)
        .with_n_threads(threads())
        .with_n_threads_batch(threads());
    let mut ctx = model.new_context(backend, params).map_err(io::Error::other)?;
    let template = model.chat_template(None).map_err(io::Error::other)?;
    let message = LlamaChatMessage::new("user".into(), format!("{}{PROMPT}", mtmd_default_marker())).map_err(io::Error::other)?;
    let text = model.apply_chat_template(&template, &[message], true).map_err(io::Error::other)?;
    let bitmap = MtmdBitmap::from_image_data(rgb.width(), rgb.height(), rgb.as_raw()).map_err(io::Error::other)?;
    let chunks = encoder
        .tokenize(MtmdInputText { text, add_special: true, parse_special: true }, &[&bitmap])
        .map_err(io::Error::other)?;
    let start = chunks.eval_chunks(encoder, &mut ctx, 0, 0, CONTEXT as i32, true).map_err(io::Error::other)?;

    let vocab = model.vocab();
    let mut sampler = LlamaSampler::greedy();
    let mut batch = LlamaBatch::new(1, 1);
    let mut bytes = Vec::new();
    for pos in (start..).take(MAX_TOKENS) {
        let token = sampler.sample(&ctx, -1);
        if vocab.is_eog(token) {
            break;
        }
        bytes.extend(vocab.token_to_piece(token, false, None));
        // One line is all that's kept.
        if String::from_utf8_lossy(&bytes).trim_start().contains('\n') {
            break;
        }
        batch.clear();
        batch.add(token, pos, &[0], true).map_err(io::Error::other)?;
        ctx.decode(&mut batch).map_err(io::Error::other)?;
    }
    let text = String::from_utf8_lossy(&bytes);
    caption(&text).ok_or_else(|| io::Error::other(format!("no description in {text:?}")))
}

/// Half the cores, up to 8: captions run in the background while the editor and autocomplete keep theirs.
fn threads() -> i32 {
    std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(1, 8)) as i32
}

/// The image shrunk to fit `SIDE`, its transparent parts on white.
fn shrink(image: DynamicImage) -> RgbImage {
    let image = if image.width().max(image.height()) > SIDE { image.resize(SIDE, SIDE, FilterType::Triangle) } else { image };
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let on_white = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
        image::Rgb([on_white(r), on_white(g), on_white(b)])
    })
}

/// The model's first line, without markdown or quotes around it.
fn caption(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(|c| matches!(c, '*' | '"' | '`')).trim();
    (!line.is_empty()).then(|| line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run with `cargo test --release -- --ignored --nocapture captions IMAGE...` once the model is downloaded.
    #[test]
    #[ignore]
    fn captions() {
        for path in std::env::args().skip_while(|arg| arg != "captions").skip(1) {
            let start = std::time::Instant::now();
            println!("{path}: {} ({:?})", describe(&fs::read(&path).unwrap()).unwrap(), start.elapsed());
        }
    }

    #[test]
    fn a_new_revision_replaces_the_old_file() {
        let folder = std::env::temp_dir().join(format!("noted-test-{}-fetch", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (source, one, two) = (folder.join("source"), "11111111aa", "22222222bb");
        let names = || {
            let mut names: Vec<_> = fs::read_dir(&folder).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        fs::write(&source, "new model").unwrap();
        fs::write(folder.join("other.gguf"), "").unwrap();
        // A file from before names had the revision, and only a complete one.
        fs::write(folder.join("m.gguf"), "old").unwrap();
        adopt_file(&folder, one, "m.gguf", 4);
        assert_eq!(names(), ["m.gguf", "other.gguf", "source"]);
        adopt_file(&folder, one, "m.gguf", 3);
        assert_eq!(names(), ["11111111-m.gguf", "other.gguf", "source"]);
        // The rest of a download goes on where it stopped.
        fs::write(folder.join("22222222-m.gguf.part"), "new").unwrap();
        let url = format!("file://{}", source.display());
        assert!(fetch(&folder, two, "m.gguf", 5, &url).is_err());
        assert_eq!(names(), ["11111111-m.gguf", "other.gguf", "source"]);
        fs::write(folder.join("22222222-m.gguf.part"), "new").unwrap();
        fetch(&folder, two, "m.gguf", 9, &url).unwrap();
        assert_eq!(names(), ["22222222-m.gguf", "other.gguf", "source"]);
        assert_eq!(fs::read_to_string(folder.join("22222222-m.gguf")).unwrap(), "new model");
        // It's there already, so nothing is asked for.
        fetch(&folder, two, "m.gguf", 9, "file:///nonexistent").unwrap();
        assert_eq!(names(), ["22222222-m.gguf", "other.gguf", "source"]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn caption_is_the_first_line_unwrapped() {
        assert_eq!(caption("\n**Chalk drawing of a house.**\nMore.").as_deref(), Some("Chalk drawing of a house."));
        assert_eq!(caption("\"A table\"").as_deref(), Some("A table"));
        assert_eq!(caption(" \n "), None);
        assert_eq!(caption("**"), None);
    }

    #[test]
    fn shrink_fits_the_square_and_puts_transparency_on_white() {
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(1536, 384, image::Rgba([0, 0, 0, 0])));
        let rgb = shrink(image);
        assert_eq!(rgb.dimensions(), (768, 192));
        assert_eq!(rgb.get_pixel(0, 0).0, [255, 255, 255]);
    }
}
