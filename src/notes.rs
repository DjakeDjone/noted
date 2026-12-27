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

/// The order of the notes in each folder of the sidebar.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Sort {
    #[default]
    Name,
    /// Newest first, as are `Created` notes.
    Modified,
    Created,
    /// By a front matter property, as text, so dates written `2024-05-31` sort by date.
    Property(String),
}

/// Kept beside the drafts folder.
pub fn sort(drafts: &Path) -> Sort {
    match fs::read_to_string(drafts.with_file_name("sort")).unwrap_or_default().trim() {
        "modified" => Sort::Modified,
        "created" => Sort::Created,
        other => other.strip_prefix("property:").map_or(Sort::Name, |key| Sort::Property(key.to_string())),
    }
}

pub fn save_sort(drafts: &Path, sort: &Sort) -> io::Result<()> {
    let text = match sort {
        Sort::Name => "name".to_string(),
        Sort::Modified => "modified".into(),
        Sort::Created => "created".into(),
        Sort::Property(key) => format!("property:{key}"),
    };
    replace(&drafts.with_file_name("sort"), text.as_bytes())
}

/// Swaps in a finished copy, so that a crash or a full disk can't leave half a file.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(path))?;
    let part = path.with_extension("part");
    fs::write(&part, bytes)?;
    fs::rename(part, path)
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

    /// The text last read or written, line endings normalized.
    pub fn on_disk(&self) -> Option<String> {
        self.disk.as_deref().map(|disk| disk.replace("\r\n", "\n"))
    }

    /// The file's text, line endings normalized, if another program changed it since we last saw it.
    pub fn changed_elsewhere(&self) -> io::Result<Option<String>> {
        Ok(read(&self.path)?.filter(|theirs| Some(theirs) != self.disk.as_deref()).map(|theirs| theirs.replace("\r\n", "\n")))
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
pub fn tree(root: &Path, sort: &Sort) -> Vec<Entry> {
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
    let folders = |entry: &Entry| -> Vec<String> { entry.folder.to_lowercase().split('/').map(String::from).collect() };
    entries.sort_by_cached_key(|entry| (folders(entry), entry.name.to_lowercase()));
    // Then within each folder; the sorts are stable, so ties stay by name.
    match sort {
        Sort::Name => {}
        Sort::Modified | Sort::Created => {
            let created = *sort == Sort::Created;
            let time = |path: &Path| fs::metadata(path).and_then(|data| if created { data.created() } else { data.modified() }).ok();
            entries.sort_by_cached_key(|entry| (folders(entry), std::cmp::Reverse(time(&entry.path))));
        }
        Sort::Property(key) => {
            let value = |path: &Path| {
                let text = fs::read_to_string(path).ok()?;
                let (_, properties) = crate::markdown::front_matter(&text)?;
                let property = properties.into_iter().find(|property| property.key.eq_ignore_ascii_case(key))?;
                Some(property.values.join(", ").to_lowercase())
            };
            // Notes without the property go last.
            entries.sort_by_cached_key(|entry| {
                let value = value(&entry.path);
                (folders(entry), value.is_none(), value)
            });
        }
    }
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
            // Most notes don't mention the name at all; only those that do, or may in an encoded link, are parsed.
            if !text.to_lowercase().contains(&stem) && !text.contains('%') {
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
    encode(&up.chain(down).collect::<Vec<_>>().join("/"))
}

/// A path as a link's target. Only what would end or change the link is encoded, so it stays readable.
pub fn encode(path: &str) -> String {
    path.replace('%', "%25").replace(' ', "%20").replace('#', "%23")
}

/// A link's target as a path: `%C3%9C` is `Ü`. As it is, if that doesn't give text.
pub fn decode(target: &str) -> String {
    let raw = target.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        let digit = |ix: usize| raw.get(ix).and_then(|byte| char::from(*byte).to_digit(16));
        if let (b'%', Some(high), Some(low)) = (raw[at], digit(at + 1), digit(at + 2)) {
            bytes.push((high * 16 + low) as u8);
            at += 3;
        } else {
            bytes.push(raw[at]);
            at += 1;
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| target.to_string())
}

/// The names of the image files that lie beside a note with this text.
pub fn images(text: &str) -> Vec<String> {
    let doc = crate::markdown::parse(text);
    let mut names: Vec<String> = doc.lines.iter().flat_map(|line| &line.images).map(|image| decode(&image.target)).collect();
    names.retain(|name| matches!(Path::new(name).components().collect::<Vec<_>>()[..], [Component::Normal(_)]));
    names.sort();
    names.dedup();
    names
}

/// Puts a file in `folder` and returns its path. An identical one of that name is reused; beside a different one
/// it gets a number, as in `image 2.png`.
pub fn add_file(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let mut n = 1;
    loop {
        let path = folder.join(numbered(Path::new(name), n));
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                let written = io::Write::write_all(&mut file, bytes);
                if written.is_err() {
                    fs::remove_file(&path).ok();
                }
                return written.map(|()| path);
            }
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            Err(_) if fs::read(&path).is_ok_and(|existing| existing == bytes) => return Ok(path),
            Err(_) => n += 1,
        }
    }
}

/// The file's name, from the second on with a number: `a.png`, `a 2.png`.
fn numbered(path: &Path, n: usize) -> String {
    if n == 1 {
        return path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    }
    let extension = path.extension().map_or(String::new(), |extension| format!(".{}", extension.to_string_lossy()));
    format!("{} {n}{extension}", name(path))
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

/// `text`, of the note at `path`, with its links changed for notes that move: `moved` gives a path its new
/// place, or the same one. Links to a note that moves lead to its new place, and if this one does, its relative
/// links still lead where they did. `entries` are the notes before the move, and `root` is the sidebar folder of
/// the new places. `also` is another folder the note's relative links may count from, as a draft's do. Call it
/// before moving files. `None` if nothing changed.
pub fn relink(text: &str, path: &Path, entries: &[Entry], moved: &impl Fn(&Path) -> PathBuf, root: &Path, also: Option<&Path>) -> Option<String> {
    let new_path = moved(path);
    let parent = |path: &Path| path.parent().map(Path::to_path_buf).unwrap_or_default();
    let (folder, new_folder) = (&parent(path), &parent(&new_path));
    let doc = crate::markdown::parse(text);
    let images = doc.lines.iter().flat_map(|line| &line.images).map(|image| (image.range.clone(), image.target.clone(), text[image.range.start..].starts_with("![[")));
    let mut changes: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    for (range, dest, wiki) in doc.links.iter().map(|link| (link.range.clone(), link.target.clone(), link.wiki)).chain(images) {
        let name = dest.split('#').next().unwrap_or("");
        if name.is_empty() || dest.contains("://") || dest.starts_with("mailto:") {
            continue;
        }
        let to = target(entries, folder, &dest, wiki).map(|from| (moved(&from), from)).filter(|(to, from)| to != from);
        let new = if let Some((to, _)) = &to {
            if !wiki {
                relative_link(new_folder, to)
            } else if name.contains('/') {
                let inside = to.strip_prefix(root).unwrap_or(to).with_extension("");
                let path: Vec<_> = inside.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
                path.join("/") + if name.ends_with(".md") { ".md" } else { "" }
            } else {
                self::name(to) + if name.ends_with(".md") { ".md" } else { "" }
            }
        } else if folder != new_folder && !wiki && !Path::new(name).is_absolute() {
            // The moved note's own link or image, which counts from its folder.
            let from = [Some(folder.as_path()), also].into_iter().flatten().map(|base| clean(&base.join(decode(name))));
            let Some(path) = from.into_iter().find(|path| path.exists()) else { continue };
            relative_link(new_folder, &moved(&path))
        } else {
            continue;
        };
        let source = &text[range.clone()];
        // After the `](`, as the link's text and title may say the same.
        let open = if wiki { Some(0) } else { source.rfind("](") };
        let Some(at) = open.and_then(|open| Some(open + source[open..].find(&dest)?)) else { continue };
        // Written as typed: `%20`, or spaces inside `<…>`.
        let new = if source[..at].ends_with('<') || wiki { new.replace("%20", " ") } else { new };
        let new = new + &dest[name.len()..];
        if new != dest {
            changes.push((range.start + at..range.start + at + dest.len(), new));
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

/// The path with `.` and `..` resolved by name, so every way to a note leads to the same path.
fn clean(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            part => clean.push(part),
        }
    }
    clean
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
    let taken = |candidate: &String| files.join(candidate).exists() || info.join(format!("{candidate}.trashinfo")).exists();
    let target = (1..)
        .map(|n| numbered(path, n))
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
    folder.join(format!("{}.md", today()))
}

/// As in `2024-05-31`, in local time.
pub fn today() -> String {
    let (y, m, d, ..) = local_time();
    format!("{y:04}-{m:02}-{d:02}")
}

/// Year, month, day, hour, minute and second, in local time where the system says what that is.
fn local_time() -> (i64, u32, u32, u32, u32, u32) {
    local_time_at(now())
}

fn now() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64
}

fn local_time_at(now: i64) -> (i64, u32, u32, u32, u32, u32) {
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
    // Losing the list only loses the ordering in the menu.
    replace(&recent_file(drafts), text.as_bytes()).ok();
}

/// The folders shown in the sidebar, in the order they were added. Kept beside the drafts folder.
pub fn folders(drafts: &Path) -> Vec<PathBuf> {
    read_paths(&drafts.with_file_name("folders"))
}

pub fn save_folders(drafts: &Path, folders: &[PathBuf]) -> io::Result<()> {
    write_paths(&drafts.with_file_name("folders"), folders)
}

/// The notes pinned to the top of the sidebar, in the order they were pinned.
pub fn pinned(drafts: &Path) -> Vec<PathBuf> {
    read_paths(&drafts.with_file_name("pinned"))
}

pub fn save_pinned(drafts: &Path, pinned: &[PathBuf]) -> io::Result<()> {
    write_paths(&drafts.with_file_name("pinned"), pinned)
}

fn read_paths(file: &Path) -> Vec<PathBuf> {
    fs::read_to_string(file).unwrap_or_default().lines().map(PathBuf::from).collect()
}

fn write_paths(file: &Path, paths: &[PathBuf]) -> io::Result<()> {
    replace(file, paths.iter().map(|path| format!("{}\n", path.display())).collect::<String>().as_bytes())
}

/// Each note's earlier versions are in a folder of their own, beside the drafts folder.
fn history_folder(drafts: &Path, note: &Path) -> PathBuf {
    // FNV-1a, which unlike `DefaultHasher` stays the same between Rust versions.
    let hash = note.as_os_str().as_encoded_bytes().iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    drafts.with_file_name("history").join(format!("{hash:016x}"))
}

/// Versions kept of each note, and how far apart in time, at least, unless asked for.
const VERSIONS: usize = 100;
const VERSIONS_APART: i64 = 10 * 60;

/// Keeps `text`, an earlier version of the note at `path`, unless one was kept in the last ten
/// minutes and this isn't `forced`. Only the newest hundred stay.
pub fn keep_version(drafts: &Path, path: &Path, text: &str, forced: bool) -> io::Result<()> {
    let versions = versions(drafts, path);
    let now = now();
    if !forced && versions.first().is_some_and(|(time, _)| now - time < VERSIONS_APART) {
        return Ok(());
    }
    let folder = history_folder(drafts, path);
    fs::create_dir_all(&folder)?;
    // A note only its owner may read has no copies that others can.
    #[cfg(unix)]
    fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    // Says whose versions they are, for anyone looking.
    fs::write(folder.join("note"), path.as_os_str().as_encoded_bytes())?;
    let time = versions.first().map_or(now, |(time, _)| now.max(time + 1));
    fs::write(folder.join(format!("{time}.md")), text)?;
    for (_, old) in versions.iter().skip(VERSIONS - 1) {
        fs::remove_file(old).ok();
    }
    Ok(())
}

/// Earlier versions of the note at `path`, the newest first, each with when it was kept.
pub fn versions(drafts: &Path, path: &Path) -> Vec<(i64, PathBuf)> {
    let mut versions: Vec<(i64, PathBuf)> = fs::read_dir(history_folder(drafts, path))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((name(&entry.path()).parse().ok()?, entry.path())))
        .collect();
    versions.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    versions
}

/// The versions of a note that was renamed or moved go with it.
pub fn move_versions(drafts: &Path, from: &Path, to: &Path) -> io::Result<()> {
    let (old, new) = (history_folder(drafts, from), history_folder(drafts, to));
    if !old.exists() {
        return Ok(());
    }
    fs::create_dir_all(&new)?;
    for (_, version) in versions(drafts, from) {
        fs::rename(&version, new.join(version.file_name().unwrap_or_default()))?;
    }
    fs::write(new.join("note"), to.as_os_str().as_encoded_bytes())?;
    fs::remove_dir_all(old)
}

/// A moment as `2024-05-31 14:03`, in local time.
pub fn when(time: i64) -> String {
    let (y, mo, d, h, mi, _) = local_time_at(time);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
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
    let body = crate::markdown::front_matter(text).map_or(text, |(range, _)| &text[range.end..]);
    let line = body.lines().find_map(|line| {
        let line = line.trim_start_matches(['#', '>', '-', '*', '+', ' ', '\t']);
        let line = ["[ ] ", "[x] ", "[X] "].iter().find_map(|task| line.strip_prefix(task)).unwrap_or(line);
        let line: String = line.chars().filter(|c| !"*`[]".contains(*c)).take(60).collect();
        line.contains(char::is_alphanumeric).then(|| line.trim().to_string())
    });
    line.unwrap_or_else(|| "Untitled".into())
}

/// Whether links can lead to a note or folder of this name: these characters mean something else in them.
pub fn linkable(name: &str) -> bool {
    !name.contains(['#', '|', '[', ']'])
}

/// A file name for a title, without characters that some systems reject or that links can't have.
pub fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| if c.is_control() || "/\\:*?\"<>|#[]".contains(c) { '-' } else { c })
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
    let target = decode(target.split('#').next()?);
    let relative = Path::new(&target);
    let plain = relative
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir | Component::ParentDir));
    if target.is_empty() || !plain || target.contains("://") {
        return None;
    }
    let path = clean(&std::path::absolute(folder.join(relative)).ok()?);
    if wiki {
        return Some(with_extension(path));
    }
    (is_markdown(&path) && path.is_file()).then_some(path)
}

/// A folder of one test's own, so each needs another `name`.
#[cfg(test)]
pub fn test_folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("noted-test-{}-{name}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

#[cfg(test)]
mod tests {
    use super::{test_folder as folder, *};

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
        assert_eq!(file_name("C# [x]"), "C- -x-.md");
        assert!(linkable("Ünï (2) & co") && !linkable("C# notes"));
        assert_eq!(title("---\ntags: [a]\n---\n# Trip"), "Trip");
    }

    #[test]
    fn lists_subfolders_and_finds_notes_by_name() {
        let root = folder("tree");
        for path in ["b.md", "A.md", "Work/Plan.md", "Work/2024/Old.md", ".git/x.md", "Zoo/z.md", "Work/notes.txt"] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "[[Plan]] and [x](../b.md)").unwrap();
        }
        let entries = tree(&root, &Sort::Name);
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
        let root = folder("relink");
        for path in ["Old.md", "Older.md", "Work/x.md", "pic.png"] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), "").unwrap();
        }
        let entries = tree(&root, &Sort::Name);
        let (from, to) = (root.join("Old.md"), root.join("Projects/New name.md"));
        let moved = |path: &Path| if path == from { to.clone() } else { path.to_path_buf() };
        // In a note in `folder`, or for another `new_folder` in the note that moves.
        let relink = |text: &str, folder: &Path, new_folder: &Path| {
            let path = if folder == new_folder { folder.join("Me.md") } else { from.clone() };
            relink(text, &path, &entries, &moved, &root, None)
        };

        let text = "[[Old]] [[old|it]] [[Old#Part]] ![[Old]] [[Older]] [a](Old.md) [b](Old.md#x) [c](Old.mdx) `[[Old]]` Old";
        assert_eq!(
            relink(text, &root, &root).unwrap(),
            "[[New name]] [[New name|it]] [[New name#Part]] ![[New name]] [[Older]] [a](Projects/New%20name.md) [b](Projects/New%20name.md#x) [c](Old.mdx) `[[Old]]` Old"
        );
        // From another folder, and wiki links that name the folder.
        let work = root.join("Work");
        assert_eq!(relink("[a](../Old.md) [[Old.md]]", &work, &work).unwrap(), "[a](../Projects/New%20name.md) [[New name.md]]");
        let (x, y) = (work.join("x.md"), root.join("Projects/y.md"));
        assert_eq!(super::relink("[[Work/x|it]] [[x]]", &root.join("Me.md"), &entries, &|path| if path == x { y.clone() } else { path.into() }, &root, None).unwrap(), "[[Projects/y|it]] [[y]]");
        assert_eq!(relink("[a](<../Old.md>)", &work, &work).unwrap(), "[a](<../Projects/New name.md>)");
        assert_eq!(relink("[[Older]] [x](Work/x.md)", &root, &root), None);
        // Only the address changes, not a text or title that says the same.
        assert_eq!(relink("[Old.md](Old.md \"Old.md\")", &root, &root).unwrap(), "[Old.md](Projects/New%20name.md \"Old.md\")");
        assert_eq!(relink("[a](%4Fld.md)", &root, &root).unwrap(), "[a](Projects/New%20name.md)");
        // The moved note's own links still lead where they did.
        assert_eq!(
            relink("[x](Work/x.md) ![p](pic.png) [web](https://a.b/c) [gone](missing.md) [me](Old.md)", &root, &root.join("Projects")).unwrap(),
            "[x](../Work/x.md) ![p](../pic.png) [web](https://a.b/c) [gone](missing.md) [me](New%20name.md)"
        );
        // A whole folder moves: links into it change, those from it still work, whatever they lead to.
        fs::write(work.join("z.md"), "").unwrap();
        let entries = tree(&root, &Sort::Name);
        let jobs = |path: &Path| path.strip_prefix(&work).map_or(path.to_path_buf(), |rest| root.join("Jobs").join(rest));
        let into = super::relink("[x](Work/x.md) [[Work/x]] [[x]] [[Work/x\\|it]] [o](Old.md)", &root.join("Old.md"), &entries, &jobs, &root, None);
        assert_eq!(into.unwrap(), "[x](Jobs/x.md) [[Jobs/x]] [[x]] [[Jobs/x\\|it]] [o](Old.md)");
        let within = |text: &str| super::relink(text, &work.join("z.md"), &entries, &jobs, &root, None);
        assert_eq!(within("[x](x.md) [o](../Old.md) ![p](../pic.png) [[x]]"), None);
        assert_eq!(within("[[Work/x]]").unwrap(), "[[Jobs/x]]");
        let link = |folder: &str, path: &str| relative_link(Path::new(folder), Path::new(path));
        assert_eq!(link("/n/a", "/n/a/My note.md"), "My%20note.md");
        assert_eq!(link("/n/a", "/n/a/b/c.md"), "b/c.md");
        assert_eq!(link("/n", "/n/C# 5%20.md"), "C%23%205%2520.md");
        assert_eq!(link("/n/a/b", "/n/x/c.md"), "../../x/c.md");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sorts_by_date_and_property() {
        let root = folder("sort");
        for (name, text) in [("a", "---\ndue: 2024-05-02\n---"), ("b", "no front matter"), ("c", "---\ndue: 2024-01-30\n---")] {
            fs::write(root.join(format!("{name}.md")), text).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let names = |sort: Sort| tree(&root, &sort).into_iter().map(|entry| entry.name).collect::<Vec<_>>();
        assert_eq!(names(Sort::Name), ["a", "b", "c"]);
        assert_eq!(names(Sort::Modified), ["c", "b", "a"]);
        assert_eq!(names(Sort::Property("Due".into())), ["c", "a", "b"]);
        let drafts = root.join("drafts");
        for sort in [Sort::Created, Sort::Property("due date".into()), Sort::Name] {
            save_sort(&drafts, &sort).unwrap();
            assert_eq!(super::sort(&drafts), sort);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keeps_earlier_versions() {
        let root = folder("versions");
        let drafts = root.join("drafts");
        let (note, moved) = (root.join("a.md"), root.join("b.md"));
        keep_version(&drafts, &note, "one", false).unwrap();
        // Too soon after the last one, unless forced.
        keep_version(&drafts, &note, "two", false).unwrap();
        keep_version(&drafts, &note, "three", true).unwrap();
        let texts = |path: &Path| versions(&drafts, path).into_iter().map(|(_, path)| fs::read_to_string(path).unwrap()).collect::<Vec<_>>();
        assert_eq!(texts(&note), ["three", "one"]);
        move_versions(&drafts, &note, &moved).unwrap();
        assert!(texts(&note).is_empty());
        assert_eq!(texts(&moved), ["three", "one"]);
        assert_eq!(when(0).len(), "1970-01-01 00:00".len());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn added_files_never_replace_others() {
        let folder = folder("add");
        let add = |bytes: &[u8]| add_file(&folder, "a b.png", bytes).unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!([add(b"one"), add(b"two"), add(b"one"), add(b"two")], ["a b.png", "a b 2.png", "a b.png", "a b 2.png"]);
        assert_eq!(fs::read(folder.join("a b.png")).unwrap(), b"one");
        assert_eq!(images("![](b%20c.png) ![x](a.png) ![](a.png) ![](../up.png) ![](https://x.y/z.png)"), ["a.png", "b c.png"]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_failed_write_keeps_the_old_list() {
        let root = folder("replace");
        let drafts = root.join("drafts");
        save_folders(&drafts, &["/a".into()]).unwrap();
        // Its copy can't be written, as on a full disk.
        fs::create_dir(root.join("folders.part")).unwrap();
        assert!(save_folders(&drafts, &["/b".into()]).is_err());
        assert_eq!(folders(&drafts), [PathBuf::from("/a")]);
        fs::remove_dir_all(root).unwrap();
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
        for name in ["Übersicht.md", "C# 5%20.md"] {
            fs::write(folder.join(name), "[x](%C3%9Cbersicht.md)").unwrap();
            assert_eq!(resolve(&folder, &encode(name), false), Some(folder.join(name)));
        }
        assert_eq!(resolve(&folder, "%C3%9Cbersicht.md", false), Some(folder.join("Übersicht.md")));
        assert_eq!(backlinks(&list(&folder), &folder.join("Übersicht.md")).len(), 1);
        // Not text once decoded, or not encoded at all.
        assert_eq!(["%FF", "100%", "%zz", "%+1", "a%2"].map(decode), ["%FF", "100%", "%zz", "%+1", "a%2"]);
        assert_eq!(resolve(&folder, "%2Fetc%2Fpasswd", true), None);
        assert_eq!(resolve(&folder, "v1.2 plan", true), Some(folder.join("v1.2 plan.md")));
        assert_eq!(resolve(&folder, "/etc/passwd", true), None);
        assert_eq!(resolve(&folder, "file:///etc/passwd", false), None);
        fs::remove_dir_all(folder).unwrap();
    }
}
