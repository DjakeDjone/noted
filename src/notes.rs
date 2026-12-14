//! Notes on disk: files in the user's folders, and drafts in a folder of our own.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

/// A note as listed in the sidebar and the menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub draft: bool,
}

#[derive(Clone)]
pub struct Note {
    pub path: PathBuf,
    /// What we last read from or wrote to the file. `None` if it doesn't exist yet.
    disk: Option<Arc<String>>,
}

impl Note {
    pub fn new(path: PathBuf) -> Self {
        Self { path, disk: None }
    }

    pub fn name(&self) -> String {
        name(&self.path)
    }

    pub fn folder(&self) -> PathBuf {
        self.path.parent().map_or_else(PathBuf::new, Path::to_path_buf)
    }

    /// Reads the file with line endings normalized to `\n`. A file that has gone missing
    /// doesn't make the note dirty, so deleting it elsewhere won't bring it back.
    pub fn read(&mut self) -> io::Result<Option<String>> {
        let Some(disk) = read(&self.path)? else { return Ok(None) };
        let text = disk.replace("\r\n", "\n");
        self.disk = Some(Arc::new(disk));
        Ok(Some(text))
    }

    pub fn is_dirty(&self, text: &str) -> bool {
        match self.disk.as_deref() {
            Some(disk) if disk.contains('\r') => disk.replace("\r\n", "\n") != text,
            Some(disk) => disk != text,
            None => !text.is_empty(),
        }
    }

    /// Writes the note. If another program changed the file since we last saw it, that version
    /// is kept as a separate note, whose path is returned.
    pub fn write(&mut self, text: &str) -> io::Result<Option<PathBuf>> {
        let windows = self.disk.as_ref().is_some_and(|disk| disk.contains("\r\n"));
        let text = if windows { text.replace('\n', "\r\n") } else { text.to_string() };
        let mut conflict = None;
        match read(&self.path)? {
            Some(theirs) if Some(&theirs) != self.disk.as_deref() && theirs != text => {
                let path = (1..)
                    .map(|n| self.folder().join(format!("{} (conflict {n}).md", self.name())))
                    .find(|path| !path.exists())
                    .unwrap();
                fs::write(&path, theirs)?;
                conflict = Some(path);
            }
            _ => {}
        }
        // Write a copy and swap it in, so a crash or full disk can't truncate the note.
        let target = self.path.canonicalize().unwrap_or(self.path.clone());
        let file_name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let copy = target.with_file_name(format!(".{file_name}.noted"));
        let result = (|| {
            let mut file = fs::File::create(&copy)?;
            if let Ok(metadata) = target.metadata() {
                file.set_permissions(metadata.permissions())?;
            }
            io::Write::write_all(&mut file, text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&copy, &target)
        })();
        if result.is_err() {
            fs::remove_file(&copy).ok();
        }
        result?;
        self.disk = Some(Arc::new(text));
        Ok(conflict)
    }

    /// Deletes the file, unless another program changed it since we last saw it.
    pub fn discard(&mut self) -> io::Result<()> {
        if self.disk.is_some() && read(&self.path)?.as_ref() == self.disk.as_deref() {
            fs::remove_file(&self.path)?;
        }
        self.disk = None;
        Ok(())
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| ["md", "markdown"].contains(&extension.to_lowercase().as_str()))
}

pub fn with_extension(path: PathBuf) -> PathBuf {
    if is_markdown(&path) {
        return path;
    }
    let mut name = path.into_os_string();
    name.push(".md");
    name.into()
}

/// Markdown files directly inside a folder, by name.
pub fn list(folder: &Path) -> Vec<Entry> {
    let mut entries: Vec<_> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_markdown(path) && !name(path).starts_with('.') && path.is_file())
        .map(|path| Entry { name: name(&path), path, draft: false })
        .collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    entries
}

/// Drafts, newest first. Their file names are creation times, so they go by their first line.
pub fn drafts(folder: &Path) -> Vec<Entry> {
    let mut entries = list(folder);
    entries.reverse();
    for entry in &mut entries {
        entry.name = title(&fs::read_to_string(&entry.path).unwrap_or_default());
        entry.draft = true;
    }
    entries
}

pub fn new_draft(folder: &Path) -> PathBuf {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis();
    (now..)
        .map(|time| folder.join(format!("{time}.md")))
        .find(|path| !path.exists())
        .unwrap()
}

/// What to call a note without a file name: its first line, minus markdown.
pub fn title(text: &str) -> String {
    let line = text.lines().find_map(|line| {
        let line = line.trim_start_matches(['#', '>', '-', '*', '+', ' ', '\t']);
        let line = ["[ ] ", "[x] ", "[X] "].iter().find_map(|task| line.strip_prefix(task)).unwrap_or(line);
        let line: String = line.chars().filter(|c| !"*`[]".contains(*c)).take(60).collect();
        line.contains(char::is_alphanumeric).then(|| line.trim().to_string())
    });
    line.unwrap_or_else(|| "Untitled".into())
}

/// A file name for a title, without characters that some systems reject.
pub fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '-' } else { c })
        .collect();
    format!("{}.md", name.trim_matches(['.', ' ']))
}

/// Where drafts live between sessions.
pub fn drafts_folder() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let data = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        home.join("AppData/Roaming")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"))
    };
    data.join("noted/drafts")
}

/// The folder to show at startup and the note to open in it, if there is one.
pub fn initial(argument: &Path) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let path = std::path::absolute(argument)?;
    if !path.is_dir() {
        return Ok((path.parent().unwrap_or(&path).to_path_buf(), Some(path)));
    }
    let folder = path.canonicalize()?;
    let first = list(&folder).into_iter().next().map(|entry| entry.path);
    Ok((folder, first))
}

/// Where a link inside a note leads. Wiki links may name a note that doesn't exist yet.
pub fn resolve(folder: &Path, target: &str, wiki: bool) -> Option<PathBuf> {
    let target = target.split('#').next()?.replace("%20", " ");
    let relative = Path::new(&target);
    let plain = relative
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir | Component::ParentDir));
    if target.is_empty() || !plain || target.contains("://") {
        return None;
    }
    let path = std::path::absolute(folder.join(relative)).ok()?;
    if wiki {
        return Some(with_extension(path));
    }
    (is_markdown(&path) && path.is_file()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("noted-test-{}-{name}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn saving_keeps_foreign_changes_and_line_endings() {
        let folder = folder("save");
        let path = folder.join("a.md");
        fs::write(&path, "one\r\ntwo").unwrap();
        let mut note = Note::new(path.clone());
        assert_eq!(note.read().unwrap().unwrap(), "one\ntwo");
        assert!(!note.is_dirty("one\ntwo"));
        assert_eq!(note.write("one\n2").unwrap(), None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\r\n2");

        fs::write(&path, "theirs").unwrap();
        let conflict = note.write("mine").unwrap().unwrap();
        assert_eq!(fs::read_to_string(conflict).unwrap(), "theirs");
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        assert_eq!(list(&folder).len(), 2);

        fs::remove_file(&path).unwrap();
        assert_eq!(note.read().unwrap(), None);
        assert!(!note.is_dirty("mine"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn drafts_are_named_after_their_first_line() {
        assert_eq!(title("\n\n## Trip **plan**\nx"), "Trip plan");
        assert_eq!(title("---\n- [x] Buy [[milk]]"), "Buy milk");
        assert_eq!(title(" \n# "), "Untitled");
        assert_eq!(file_name("a/b: c?"), "a-b- c-.md");
        assert_eq!(file_name("../x"), "-x.md");
    }

    #[test]
    fn resolves_links() {
        let folder = folder("links");
        fs::write(folder.join("b c.md"), "").unwrap();
        assert_eq!(resolve(&folder, "b%20c.md#x", false), Some(folder.join("b c.md")));
        assert_eq!(resolve(&folder, "missing.md", false), None);
        assert_eq!(resolve(&folder, "v1.2 plan", true), Some(folder.join("v1.2 plan.md")));
        assert_eq!(resolve(&folder, "/etc/passwd", true), None);
        assert_eq!(resolve(&folder, "file:///etc/passwd", false), None);
        fs::remove_dir_all(folder).unwrap();
    }
}
