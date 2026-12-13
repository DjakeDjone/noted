//! Describes an image in a few words with Mirage (https://huggingface.co/Cactus-Compute/mirage): 22 MB, runs on
//! this computer in under a second, through the Cactus engine that build.rs links in.

use futures::{FutureExt, future::Shared};
use gpui::{App, Global, Task};
use std::{
    ffi::{CStr, c_char, c_int, c_ulonglong},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    ptr,
    sync::{Mutex, PoisonError},
};

/// The commit the code below was written for.
const REVISION: &str = "76c1e9e53381aca8fc3843c636216c96ff220122";
const FILE: &str = "mirage.cact";
pub const SIZE: &str = "22 MB";
const BYTES: u64 = 21_611_043;

fn folder() -> PathBuf {
    crate::notes::drafts_folder().with_file_name("captioning")
}

pub fn downloaded() -> bool {
    folder().join(FILE).exists()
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
    let bytes = fs::metadata(folder().join(format!("{FILE}.part"))).map_or(0, |metadata| metadata.len());
    Some((bytes as f32 / BYTES as f32).min(1.))
}

fn download_model() -> io::Result<()> {
    let folder = folder();
    // The earlier models' files, BLIP-large's 270 MB among them.
    for old in ["blip-image-captioning-large-q4k.gguf", "tokenizer.json", "model.safetensors", "vocab.txt"] {
        fs::remove_file(folder.join(old)).ok();
    }
    fetch(&folder, FILE, &format!("https://huggingface.co/Cactus-Compute/mirage/resolve/{REVISION}/{FILE}"))
}

/// Downloads `url` to `folder/file`, resuming a partial download.
// shortcut: downloads with the system's curl, not an HTTP library; add one if curl is missing somewhere.
pub fn fetch(folder: &Path, file: &str, url: &str) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let part = folder.join(format!("{file}.part"));
    let output = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location", "--continue-at", "-", "--output"])
        .arg(&part)
        .arg(url)
        .output()
        .map_err(|error| io::Error::other(format!("can't run curl: {error}")))?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()));
    }
    // Only a complete file gets its real name.
    fs::rename(part, folder.join(file))
}

// The engine's C interface (cactus.h).
unsafe extern "C" {
    fn cactus_load(cact: *const u8, n: c_ulonglong) -> c_int;
    fn cactus_last_error() -> *const c_char;
    fn cactus_describe(
        rgb: *const u8,
        width: c_int,
        height: c_int,
        options: *const c_char,
        language: *const c_char,
        keywords: *const c_char,
        out: *mut c_char,
        out_capacity: c_int,
    ) -> c_int;
}

/// Describes an encoded image (PNG, JPEG, …) in a few words, in lower case. The engine holds one model and runs
/// one image at a time; the model stays loaded (about 50 MB) once used.
pub fn describe(image: &[u8]) -> io::Result<String> {
    let rgb = image::load_from_memory(image).map_err(io::Error::other)?.to_rgb8();
    let mut out = vec![0u8; 64 * 1024];
    {
        static LOADED: Mutex<bool> = Mutex::new(false);
        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        if !*loaded {
            let model = fs::read(folder().join(FILE))?;
            // The engine copies the model.
            check(unsafe { cactus_load(model.as_ptr(), model.len() as c_ulonglong) })?;
            *loaded = true;
        }
        // Only its notes, which name what the image shows: skips the object outlines and text positions.
        let options = c"{\"sections\":[\"reasoning\"]}";
        check(unsafe {
            cactus_describe(
                rgb.as_ptr(),
                rgb.width() as c_int,
                rgb.height() as c_int,
                options.as_ptr(),
                ptr::null(),
                ptr::null(),
                out.as_mut_ptr().cast(),
                out.len() as c_int,
            )
        })?;
    }
    let json = CStr::from_bytes_until_nul(&out).map_err(io::Error::other)?.to_string_lossy();
    caption(&json).ok_or_else(|| io::Error::other(format!("no description in {json}")))
}

fn check(code: c_int) -> io::Result<()> {
    if code >= 0 {
        return Ok(());
    }
    let error = unsafe { cactus_last_error() };
    Err(io::Error::other(if error.is_null() {
        "the captioning model failed".into()
    } else {
        unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned()
    }))
}

/// Mirage's notes read "lang: en | two spotted dogs, pink blanket | dogs are pets …": the second part is the caption.
fn caption(json: &str) -> Option<String> {
    let notes: serde_json::Value = serde_json::from_str(json).ok()?;
    let caption = notes["reasoning"].as_str()?.split(" | ").nth(1)?.trim();
    (!caption.is_empty()).then(|| caption.to_string())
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
    fn caption_is_the_second_note() {
        let json = r#"{"reasoning":"lang: en | two spotted dogs, pink blanket | dogs are pets | breed unknown"}"#;
        assert_eq!(caption(json).as_deref(), Some("two spotted dogs, pink blanket"));
        assert_eq!(caption(r#"{"reasoning":"lang: en"}"#), None);
        assert_eq!(caption("{}"), None);
    }
}
