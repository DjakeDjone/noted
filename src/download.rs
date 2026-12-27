//! Downloads the models of src/complete.rs and src/caption.rs from Hugging Face.

use futures::{FutureExt, future::Shared};
use gpui::{App, Global, Task};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub struct Model {
    /// Its folder, beside the one for drafts.
    pub folder: &'static str,
    /// Where it is on https://huggingface.co, and the commit the code that runs it was written for.
    pub repository: &'static str,
    pub revision: &'static str,
    /// Their names, and their sizes in bytes.
    pub files: &'static [(&'static str, u64)],
}

pub type Download = Shared<Task<Result<(), String>>>;

/// The downloads started so far, by the model's folder.
#[derive(Default)]
struct Downloads(HashMap<&'static str, Download>);
impl Global for Downloads {}

impl Model {
    pub fn folder(&self) -> PathBuf {
        crate::notes::drafts_folder().with_file_name(self.folder)
    }

    pub fn path(&self, file: &str) -> PathBuf {
        self.folder().join(local(self.revision, file))
    }

    pub fn downloaded(&self) -> bool {
        self.files.iter().all(|(file, _)| self.path(file).exists())
    }

    /// Gives the files of versions up to 0.2.0 their new names.
    pub fn adopt(&self) {
        self.files.iter().for_each(|(file, bytes)| adopt(&self.folder(), self.revision, file, *bytes));
    }

    /// Done at once if the model is here, else the download running, else a new one.
    pub fn download(&'static self, cx: &mut App) -> Download {
        if self.downloaded() {
            return Task::ready(Ok(())).shared();
        }
        if let Some(task) = cx.default_global::<Downloads>().0.get(self.folder)
            && !matches!(task.peek(), Some(Err(_)))
        {
            return task.clone();
        }
        let task = cx.background_executor().spawn(async { self.fetch().map_err(|error| error.to_string()) }).shared();
        cx.default_global::<Downloads>().0.insert(self.folder, task.clone());
        task
    }

    /// How far the running download is, from 0 to 1.
    pub fn progress(&self, cx: &App) -> Option<f32> {
        cx.try_global::<Downloads>()?.0.get(self.folder).filter(|task| task.peek().is_none())?;
        let size = |path: PathBuf| fs::metadata(path).map_or(0, |metadata| metadata.len());
        let done = |file: &str| size(self.path(file)).max(size(self.path(&format!("{file}.part"))));
        let total: u64 = self.files.iter().map(|(_, bytes)| bytes).sum();
        let done: u64 = self.files.iter().map(|(file, bytes)| done(file).min(*bytes)).sum();
        Some(done as f32 / total as f32)
    }

    fn fetch(&self) -> io::Result<()> {
        for (file, bytes) in self.files {
            let url = format!("https://huggingface.co/{}/resolve/{}/{file}", self.repository, self.revision);
            fetch(&self.folder(), self.revision, file, *bytes, &url)?;
        }
        Ok(())
    }
}

/// What a model file is called on this computer. With the revision in it, a new model never passes for an old one,
/// nor continues its download.
fn local(revision: &str, file: &str) -> String {
    format!("{}-{file}", &revision[..8])
}

/// Renames a file that was downloaded before names had the revision.
// shortcut: takes it for this revision's, so remove this when a model's `revision` changes.
fn adopt(folder: &Path, revision: &str, file: &str, bytes: u64) {
    let (old, new) = (folder.join(file), folder.join(local(revision, file)));
    if !new.exists() && fs::metadata(&old).is_ok_and(|metadata| metadata.len() == bytes) {
        fs::rename(old, new).ok();
    }
}

/// Downloads `url`, a file of `bytes`, to `folder` unless it's there, resuming a partial download. Then deletes the
/// file's other revisions.
// shortcut: downloads with the system's curl, not an HTTP library; add one if curl is missing somewhere.
fn fetch(folder: &Path, revision: &str, file: &str, bytes: u64, url: &str) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_revision_replaces_the_old_file() {
        let folder = crate::notes::test_folder("fetch");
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
        adopt(&folder, one, "m.gguf", 4);
        assert_eq!(names(), ["m.gguf", "other.gguf", "source"]);
        adopt(&folder, one, "m.gguf", 3);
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
}
