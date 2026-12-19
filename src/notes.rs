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
    /// The subfolder it's in, relative to `root`, as in `Projects/2024`. Empty at the top.
    pub folder: String,
    /// The sidebar folder it's listed under. Empty for drafts.
    pub root: PathBuf,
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
        .map(|path| Entry { name: name(&path), path, draft: false, folder: String::new(), root: PathBuf::new() })
        .collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    entries
}

/// Every note in a folder and its subfolders: first the top level, then each subfolder by name.
/// Hidden folders (`.git`, `.obsidian`, `.trash`) are skipped, and so is anything linked from elsewhere.
pub fn tree(root: &Path) -> Vec<Entry> {
    // shortcut: stops after this many folders, so opening a home folder stays quick; index in the background if that's too few.
    const MAX_FOLDERS: usize = 2000;
    let mut entries = list(root);
    let mut folders = vec![(root.to_path_buf(), String::new())];
    let mut seen = 0;
    while let Some((folder, relative)) = folders.pop() {
        seen += 1;
        if seen > MAX_FOLDERS {
            break;
        }
        let mut subfolders: Vec<_> = fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.') && name != "node_modules")
            .collect();
        // Popped last to first, so reversed to visit them by name.
        subfolders.sort_by_key(|name| std::cmp::Reverse(name.to_lowercase()));
        for name in subfolders {
            let path = folder.join(&name);
            let relative = if relative.is_empty() { name } else { format!("{relative}/{name}") };
            entries.extend(list(&path).into_iter().map(|entry| Entry { folder: relative.clone(), ..entry }));
            folders.push((path, relative));
        }
    }
    // By folder name at each level, so `Work/2024` stays with `Work` rather than after `Work 2`.
    entries.sort_by_cached_key(|entry| {
        let folders: Vec<String> = entry.folder.to_lowercase().split('/').map(String::from).collect();
        (folders, entry.name.to_lowercase())
    });
    for entry in &mut entries {
        entry.root = root.to_path_buf();
    }
    entries
}

/// The note a wiki link names when it isn't next to the linking note: `[[Plan]]` is any note called
/// Plan, `[[Projects/Plan]]` the one in that subfolder.
pub fn find(entries: &[Entry], target: &str) -> Option<PathBuf> {
    let target = target.split(['#', '|']).next()?.trim();
    let target = target.strip_suffix(".md").unwrap_or(target).to_lowercase();
    let (folder, name) = target.rsplit_once('/').unwrap_or(("", &target));
    entries
        .iter()
        .filter(|entry| !entry.draft && entry.name.to_lowercase() == name)
        .find(|entry| folder.is_empty() || entry.folder.to_lowercase() == folder)
        .map(|entry| entry.path.clone())
}

/// Where a link in a note in `folder` leads: next to it, or for a wiki link any note of that name.
pub fn target(entries: &[Entry], folder: &Path, target: &str, wiki: bool) -> Option<PathBuf> {
    let path = resolve(folder, target, wiki)?;
    if wiki && !path.is_file() {
        return find(entries, target).or(Some(path));
    }
    Some(path)
}

/// The notes with a link to `path`.
// shortcut: reads every note on each listing; keep an index of links if folders reach thousands of notes.
pub fn backlinks(entries: &[Entry], path: &Path) -> Vec<Entry> {
    let stem = name(path).to_lowercase();
    entries
        .iter()
        .filter(|entry| entry.path != path)
        .filter(|entry| {
            let Ok(text) = fs::read_to_string(&entry.path) else { return false };
            // Most notes don't mention the name at all; only those are parsed.
            if !text.to_lowercase().contains(&stem) && !text.contains(&stem.replace(' ', "%20")) {
                return false;
            }
            let folder = entry.path.parent().unwrap_or(Path::new(""));
            crate::markdown::parse(&text).links.iter().any(|link| {
                target(entries, folder, &link.target, link.wiki).is_some_and(|found| found == path)
            })
        })
        .cloned()
        .collect()
}

/// Every link between two listed notes, as indices into `entries`: each pair once, either way round.
// shortcut: reads every note, like `backlinks`; share one link index with it if folders reach thousands of notes.
pub fn links(entries: &[Entry]) -> Vec<(usize, usize)> {
    let index: std::collections::HashMap<&Path, usize> = entries.iter().enumerate().map(|(ix, entry)| (entry.path.as_path(), ix)).collect();
    let mut links = Vec::new();
    for (from, entry) in entries.iter().enumerate() {
        let Ok(text) = fs::read_to_string(&entry.path) else { continue };
        let folder = entry.path.parent().unwrap_or(Path::new(""));
        for link in crate::markdown::parse(&text).links {
            if let Some(&to) = target(entries, folder, &link.target, link.wiki).and_then(|path| index.get(path.as_path()))
                && to != from
            {
                links.push((from.min(to), from.max(to)));
            }
        }
    }
    links.sort_unstable();
    links.dedup();
    links
}

/// How a note in `folder` links to `path`: `Plan.md`, `Work/Plan.md` or `../Plan.md`, spaces as `%20`.
pub fn relative_link(folder: &Path, path: &Path) -> String {
    let (from, to): (Vec<_>, Vec<_>) = (folder.components().collect(), path.components().collect());
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..".to_string(), from.len() - shared);
    let down = to[shared..].iter().map(|part| part.as_os_str().to_string_lossy().into_owned());
    up.chain(down).collect::<Vec<_>>().join("/").replace(' ', "%20")
}

/// Gives a note another name or place, which must be free.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("“{}” already exists", name(to))));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(from, to)
}

/// `text` with its links to the note called `old` changed to `new`: `[[old]]`, `[[old|…]]`, `[[old#…]]`
/// and `[…](old.md)`. `None` if there were none.
// shortcut: wiki links with a folder (`[[Projects/old]]`) and markdown links into other folders keep the old name.
pub fn relink(text: &str, old: &str, new: &str) -> Option<String> {
    let encoded = |name: &str| name.replace(' ', "%20");
    let lower = crate::palette::lowercase(text);
    let wiki = format!("[[{}", crate::palette::lowercase(old));
    let mut changes: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (ix, _) in lower.match_indices(&wiki) {
        let end = ix + wiki.len();
        if matches!(lower.as_bytes().get(end), Some(b']' | b'|' | b'#')) {
            changes.push((ix + 2..end, new.to_string()));
        }
    }
    for old_link in [format!("]({old}.md"), format!("]({}.md", encoded(old))] {
        for (ix, _) in text.match_indices(&old_link) {
            if matches!(text.as_bytes().get(ix + old_link.len()), Some(b')' | b'#' | b' ')) && !changes.iter().any(|(range, _)| range.start == ix + 2) {
                let new = if old_link.contains("%20") { encoded(new) } else { new.to_string() };
                changes.push((ix + 2..ix + old_link.len() - 3, new));
            }
        }
    }
    if changes.is_empty() {
        return None;
    }
    changes.sort_by_key(|(range, _)| range.start);
    let mut out = String::new();
    let mut at = 0;
    for (range, new) in changes {
        out.push_str(&text[at..range.start]);
        out.push_str(&new);
        at = range.end;
    }
    out.push_str(&text[at..]);
    Some(out)
}

/// Moves a note to the trash, where the file manager can restore it.
pub fn trash(path: &Path) -> io::Result<()> {
    let bin = if cfg!(target_os = "linux") {
        data_folder().join("Trash")
    } else if cfg!(target_os = "macos") {
        std::env::home_dir().unwrap_or_default().join(".Trash")
    } else {
        data_folder().join("noted/trash")
    };
    trash_into(path, &bin)
}

fn trash_into(path: &Path, bin: &Path) -> io::Result<()> {
    let linux = cfg!(target_os = "linux");
    let (files, info) = if linux { (bin.join("files"), bin.join("info")) } else { (bin.to_path_buf(), bin.to_path_buf()) };
    fs::create_dir_all(&files)?;
    fs::create_dir_all(&info)?;
    let file_name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (stem, extension) = (name(path), path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy())));
    let taken = |candidate: &String| files.join(candidate).exists() || info.join(format!("{candidate}.trashinfo")).exists();
    let target = (1..)
        .map(|n| if n == 1 { file_name.clone() } else { format!("{stem} {n}{extension}") })
        .find(|candidate| !taken(candidate))
        .unwrap();
    if linux {
        // The freedesktop.org trash: the file, and where it came from.
        let original = std::path::absolute(path)?;
        let encoded: String = original
            .to_string_lossy()
            .bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect();
        let (y, mo, d, h, mi, s) = local_time();
        let date = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}");
        fs::write(info.join(format!("{target}.trashinfo")), format!("[Trash Info]\nPath={encoded}\nDeletionDate={date}\n"))?;
    }
    let destination = files.join(&target);
    if fs::rename(path, &destination).is_err() {
        // Another disk: copy it over first.
        fs::copy(path, &destination)?;
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Today's note, as in `2024-05-31.md`.
pub fn daily(folder: &Path) -> PathBuf {
    let (y, m, d, ..) = local_time();
    folder.join(format!("{y:04}-{m:02}-{d:02}.md"))
}

/// Year, month, day, hour, minute and second, in local time where the system says what that is.
fn local_time() -> (i64, u32, u32, u32, u32, u32) {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64;
    #[cfg(unix)]
    {
        // SAFETY: localtime_r only writes the `tm` it's given.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let time = now as libc::time_t;
        if !unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
            let field = |value: libc::c_int| value as u32;
            return (i64::from(tm.tm_year) + 1900, field(tm.tm_mon) + 1, field(tm.tm_mday), field(tm.tm_hour), field(tm.tm_min), field(tm.tm_sec));
        }
    }
    let (y, m, d) = civil(now.div_euclid(86400));
    let seconds = now.rem_euclid(86400) as u32;
    (y, m, d, seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// The UTC date `days` after 1970-01-01, by Howard Hinnant's `civil_from_days`.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Kept beside the drafts folder.
fn recent_file(drafts: &Path) -> PathBuf {
    drafts.with_file_name("recent")
}

/// Notes opened lately, the latest first.
pub fn recent(drafts: &Path) -> Vec<PathBuf> {
    fs::read_to_string(recent_file(drafts)).unwrap_or_default().lines().map(PathBuf::from).collect()
}

/// Puts `path` first among the recent notes.
pub fn opened(recent: &mut Vec<PathBuf>, path: &Path, drafts: &Path) {
    recent.retain(|other| other != path);
    recent.insert(0, path.to_path_buf());
    recent.truncate(30);
    let text: String = recent.iter().map(|path| format!("{}\n", path.display())).collect();
    let file = recent_file(drafts);
    // Losing the list only loses the ordering in the menu.
    fs::create_dir_all(file.parent().unwrap_or(&file)).and_then(|()| fs::write(file, text)).ok();
}

/// The folders shown in the sidebar, in the order they were added. Kept beside the drafts folder.
pub fn folders(drafts: &Path) -> Vec<PathBuf> {
    fs::read_to_string(drafts.with_file_name("folders")).unwrap_or_default().lines().map(PathBuf::from).collect()
}

pub fn save_folders(drafts: &Path, folders: &[PathBuf]) -> io::Result<()> {
    let file = drafts.with_file_name("folders");
    fs::create_dir_all(file.parent().unwrap_or(&file))?;
    fs::write(file, folders.iter().map(|path| format!("{}\n", path.display())).collect::<String>())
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
    data_folder().join("noted/drafts")
}

/// Where programs keep the user's data, such as `~/.local/share`.
fn data_folder() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        home.join("AppData/Roaming")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"))
    }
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
    // `..` is resolved by name, so that every way to a note leads to the same path.
    let mut path = PathBuf::new();
    for part in std::path::absolute(folder.join(relative)).ok()?.components() {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            part => path.push(part),
        }
    }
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
    fn lists_subfolders_and_finds_notes_by_name() {
        let root = folder("tree");
        for path in ["b.md", "A.md", "Work/Plan.md", "Work/2024/Old.md", ".git/x.md", "Zoo/z.md", "Work/notes.txt"] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "[[Plan]] and [x](../b.md)").unwrap();
        }
        let entries = tree(&root);
        let found: Vec<_> = entries.iter().map(|entry| format!("{}:{}", entry.folder, entry.name)).collect();
        assert_eq!(found, [":A", ":b", "Work:Plan", "Work/2024:Old", "Zoo:z"]);
        assert_eq!(find(&entries, "plan#Goals"), Some(root.join("Work/Plan.md")));
        assert_eq!(find(&entries, "Work/2024/old"), Some(root.join("Work/2024/Old.md")));
        assert_eq!(find(&entries, "Zoo/Plan"), None);
        assert_eq!(target(&entries, &root.join("Zoo"), "Plan", true), Some(root.join("Work/Plan.md")));
        assert_eq!(target(&entries, &root, "New", true), Some(root.join("New.md")));
        let names = |entries: Vec<Entry>| entries.into_iter().map(|entry| entry.name).collect::<Vec<_>>();
        assert_eq!(names(backlinks(&entries, &root.join("Work/Plan.md"))), ["A", "b", "Old", "z"]);
        assert_eq!(names(backlinks(&entries, &root.join("b.md"))), ["Plan", "z"]);
        // A, b, Plan, Old, z: everyone links Plan, and Plan and z reach b; Plan's link to itself is left out.
        assert_eq!(links(&entries), [(0, 2), (1, 2), (1, 4), (2, 3), (2, 4)]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renaming_updates_links() {
        let text = "[[Old]] [[old|it]] [[Old#Part]] ![[Old]] [[Older]] [a](Old.md) [b](Old.md#x) [c](Old.mdx) Old";
        assert_eq!(
            relink(text, "Old", "New name").unwrap(),
            "[[New name]] [[New name|it]] [[New name#Part]] ![[New name]] [[Older]] [a](New name.md) [b](New name.md#x) [c](Old.mdx) Old"
        );
        assert_eq!(relink("[a](My%20note.md)", "My note", "Yours").unwrap(), "[a](Yours.md)");
        assert_eq!(relink("[[Other]]", "Old", "New"), None);
        let link = |folder: &str, path: &str| relative_link(Path::new(folder), Path::new(path));
        assert_eq!(link("/n/a", "/n/a/My note.md"), "My%20note.md");
        assert_eq!(link("/n/a", "/n/a/b/c.md"), "b/c.md");
        assert_eq!(link("/n/a/b", "/n/x/c.md"), "../../x/c.md");
    }

    #[test]
    fn trashed_notes_can_come_back() {
        let root = folder("trash");
        let path = root.join("gone soon.md");
        for _ in 0..2 {
            fs::write(&path, "bye").unwrap();
            trash_into(&path, &root.join("Trash")).unwrap();
            assert!(!path.exists());
        }
        if cfg!(target_os = "linux") {
            assert_eq!(fs::read_to_string(root.join("Trash/files/gone soon 2.md")).unwrap(), "bye");
            let info = fs::read_to_string(root.join("Trash/info/gone soon.md.trashinfo")).unwrap();
            assert!(info.starts_with("[Trash Info]\nPath=/") && info.contains("gone%20soon.md\nDeletionDate=20"), "{info}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dates_count_from_1970() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_723), (2024, 1, 1));
        assert_eq!(civil(19_783), (2024, 3, 1));
        assert_eq!(civil(-1), (1969, 12, 31));
        let (y, m, d, ..) = local_time();
        assert!(y >= 2024 && (1..=12).contains(&m) && (1..=31).contains(&d));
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
