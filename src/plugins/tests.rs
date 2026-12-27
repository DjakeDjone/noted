//! Runs the store's own plugins, and some bad ones, in the real engine.

use super::{
    Manifest,
    engine::{self, Highlight, Message, Open, Outcome, Shared},
    view::Drawing,
};
use crate::notes::Entry;
use futures::{channel::oneshot, executor::block_on};
use serde_json::{Value, json};
use std::{
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

/// One running plugin, with notes of its own in a temporary folder.
struct Bench {
    root: PathBuf,
    messages: Sender<Message>,
    heard: Receiver<Outcome>,
    /// What it said when it was loaded.
    first: Outcome,
    commands: Vec<String>,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
}

impl Bench {
    /// `notes` are paths and texts; the first is open.
    fn start(manifest: Manifest, source: &str, notes: &[(&str, &str)]) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!("noted-plugin-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        let (folder, plugin) = (root.join("notes"), root.join("plugin"));
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("main.js"), source).unwrap();
        let mut entries = Vec::new();
        for (name, text) in notes {
            let path = folder.join(name).with_extension("md");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            let folder_name = Path::new(name).parent().unwrap().to_string_lossy().into_owned();
            entries.push(Entry { name: crate::notes::name(&path), path, draft: false, folder: folder_name, root: folder.clone() });
        }
        let shared = Arc::new(Mutex::new(Shared { entries, folder, drafts: root.join("drafts"), open: None }));
        let stop = Arc::new(AtomicBool::new(false));
        let (theirs, stopped) = (shared.clone(), stop.clone());
        let ((messages, inbox), (send, heard)) = (channel(), channel());
        std::thread::spawn(move || {
            engine::run(manifest, plugin, theirs, stopped, inbox, |outcome| {
                send.send(outcome).ok();
            });
        });
        let mut first: Outcome = heard.recv_timeout(Duration::from_secs(20)).unwrap();
        let commands = first.registered.as_mut().map(|offers| std::mem::take(&mut offers.commands)).unwrap_or_default();
        Self { root, messages, heard, first, commands, shared, stop }
    }

    /// Runs a plugin of the store.
    fn store(id: &str, notes: &[(&str, &str)]) -> Self {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("store/plugins").join(id);
        let bench = Self::start(super::read(&folder).unwrap(), &fs::read_to_string(folder.join("main.js")).unwrap(), notes);
        assert_eq!(bench.first.error, None);
        bench
    }

    fn js(permissions: &[&str], onload: &str, notes: &[(&str, &str)]) -> Self {
        let source = format!("export default class extends Plugin {{ onload() {{ {onload} }} }}");
        Self::start(manifest(permissions), &source, notes)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join("notes").join(name).with_extension("md")
    }

    fn open(&self, text: &str) -> Open {
        Open { path: self.path("Open"), name: "Open".into(), text: text.into() }
    }

    fn hear(&self) -> Outcome {
        self.heard.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    fn call(&self, call: Value, text: &str, selection: Range<usize>) -> Outcome {
        self.messages.send(Message::Call { call, note: self.open(text), selection }).unwrap();
        self.hear()
    }

    /// Runs a command on `text`, with the selection between two `|`, and returns the result the same way.
    fn run(&self, name: &str, text: &str) -> String {
        let command = self.commands.iter().position(|command| command == name).unwrap_or_else(|| panic!("{name} in {:?}", self.commands));
        let start = text.find('|').unwrap();
        let end = text[start + 1..].find('|').map_or(start, |end| start + end);
        let outcome = self.call(json!({ "kind": "command", "index": command }), &text.replace('|', ""), start..end);
        assert_eq!(outcome.error, None);
        let Some(edit) = outcome.edits.into_iter().next() else { return text.to_string() };
        let (mut text, selection) = (edit.text, edit.selection.unwrap());
        text.insert(selection.end, '|');
        if !selection.is_empty() {
            text.insert(selection.start, '|');
        }
        text
    }

    fn tell(&self, event: &'static str, text: &str) -> Outcome {
        self.messages.send(Message::Note { event, note: self.open(text), from: None }).unwrap();
        self.hear()
    }

    fn set(&self, key: &str, value: Value) -> Outcome {
        self.messages.send(Message::Setting { key: key.into(), value }).unwrap();
        self.hear()
    }

    fn draw(&self, language: &str, source: &str) -> Result<Arc<Drawing>, String> {
        let (reply, drawn) = oneshot::channel();
        self.messages.send(Message::Block { language: language.into(), source: source.into(), view: "1".into(), reply }).unwrap();
        block_on(drawn).unwrap()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

fn manifest(permissions: &[&str]) -> Manifest {
    Manifest::parse(&json!({ "id": "test", "name": "Test", "version": "1", "permissions": permissions })).unwrap()
}

/// All the text of a drawing, in order.
fn text(json: &Value) -> Vec<String> {
    let mut found: Vec<String> = ["text", "label"].iter().filter_map(|key| json[key].as_str().map(str::to_string)).collect();
    for key in ["children", "header", "rows"] {
        for child in json[key].as_array().into_iter().flatten() {
            match child.as_array() {
                Some(row) => found.extend(row.iter().flat_map(text)),
                None => found.extend(text(child)),
            }
        }
    }
    found
}

/// What a click on the part with this label sends.
fn click(json: &Value, label: &str) -> Option<u64> {
    if json["label"] == label {
        return json["click"].as_u64();
    }
    ["children", "rows"].iter().flat_map(|key| json[key].as_array().into_iter().flatten()).find_map(|child| match child.as_array() {
        Some(row) => row.iter().find_map(|cell| click(cell, label)),
        None => click(child, label),
    })
}

#[test]
fn commands_change_the_note_and_count_text_like_the_editor() {
    let bench = Bench::js(&[], r#"
        this.addCommand({ name: "Wrap", run: editor => editor.replaceSelection(`<${editor.getSelection()}>`) });
        this.addCommand({ name: "Later", run: async editor => { await null; editor.replaceSelection("ü😀"); } });
        this.addCommand({ name: "Fail", run: editor => { editor.replaceSelection("x"); nothing(); } });
    "#, &[]);
    assert_eq!(bench.run("Wrap", "ä😀 |wörd| b"), "ä😀 <wörd>| b");
    assert_eq!(bench.run("Later", "😀|"), "😀ü😀|");
    let failed = bench.call(json!({ "kind": "command", "index": 2 }), "a", 0..0);
    assert!(failed.error.as_ref().unwrap().contains("nothing") && failed.error.unwrap().contains("line 4"));
    assert_eq!(bench.run("Wrap", "|a|"), "<a>|");
}

#[test]
fn a_stuck_plugin_is_stopped() {
    let bench = Bench::js(&[], r#"
        this.registerEvent("change", () => { while (true) {} });
        this.registerEvent("save", () => { const again = () => { Promise.resolve().then(again); }; again(); });
        this.addCommand({ name: "Ok", run: editor => editor.replaceSelection("ok") });
    "#, &[]);
    let start = Instant::now();
    assert!(bench.tell("change", "a").error.unwrap().contains("longer than 1 s"));
    assert_eq!(bench.run("Ok", "|"), "ok|");
    let before = Instant::now();
    let endless = bench.tell("save", "a").error;
    assert!(endless.as_ref().is_some_and(|error| error.contains("longer than 1 s")), "{endless:?} after {:?}", before.elapsed());
    assert!(!bench.tell("change", "a").stopped);
    let last = bench.hear();
    assert!(last.stopped && last.error.unwrap().contains("too slow three times"));
    assert!(start.elapsed() < Duration::from_secs(15));
}

#[test]
fn a_plugin_that_fills_its_memory_can_go_on() {
    let bench = Bench::js(&[], r#"
        this.registerEvent("open", () => { const all = []; while (true) all.push("x".repeat(1000)); });
        this.addCommand({ name: "Ok", run: editor => editor.replaceSelection("ok") });
    "#, &[]);
    // Out of memory, or out of time close to it.
    assert!(bench.tell("open", "a").error.is_some());
    assert_eq!(bench.run("Ok", "|"), "ok|");
}

#[test]
fn plugins_only_do_what_they_were_allowed() {
    let source = r#"
        const attempt = f => { try { return String(f()); } catch (error) { return error.message; } };
        this.addCommand({ name: "Try", run: editor => editor.replaceSelection([
            attempt(() => this.notes.list().length),
            attempt(() => this.notes.write(editor.path.replace("Open", "Other"), "gone")),
            attempt(() => this.notes.read(editor.path.replace("Open.md", "../secret.txt"))),
            attempt(() => this.notes.create("../out", "x")),
            attempt(() => this.fetch("file:///etc/passwd").text.length),
            attempt(() => this.fetch("http://localhost:1/", { headers: { "@/etc/passwd": "" } }).status),
            typeof require + typeof process + typeof std + typeof __host,
        ].join("\n")) });
    "#;
    let notes = [("Open", ""), ("Other", "kept")];
    let bench = Bench::js(&[], source, &notes);
    let denied = |permission: &str| format!("needs the “{permission}” permission in its manifest.json");
    let nothing = "undefined".repeat(4);
    let (read, write, network) = (denied("notes:read"), denied("notes:write"), denied("network"));
    assert_eq!(bench.run("Try", "|"), format!("{read}\n{write}\n{read}\n{write}\n{network}\n{network}\n{nothing}|"));

    let bench = Bench::js(&["notes:read", "notes:write", "network"], source, &notes);
    fs::write(bench.root.join("secret.txt"), "secret").unwrap();
    let result = bench.run("Try", "|");
    let lines: Vec<&str> = result.lines().collect();
    assert_eq!(lines[..2], ["2", "null"]);
    assert!(lines[2].starts_with("there is no note"));
    assert!(lines[3].starts_with("can't create"));
    assert!(lines[4].starts_with("can't fetch"));
    assert_eq!(lines[5], "“@/etc/passwd” isn't a header");
    assert_eq!(fs::read_to_string(bench.path("Other")).unwrap(), "gone");
    // What was there is among the note's earlier versions.
    assert_eq!(crate::notes::versions(&bench.root.join("drafts"), &bench.path("Other")).len(), 1);
    assert!(!bench.root.join("out.md").exists());
}

/// A call of the command `name`, by its place.
fn command(bench: &Bench, name: &str) -> Value {
    json!({ "kind": "command", "index": bench.commands.iter().position(|command| command == name).unwrap() })
}

#[test]
fn an_edit_that_went_wrong_is_not_made_later() {
    let bench = Bench::js(&[], r#"
        this.addPanel("P", () => {
            const bad = this.bad;
            this.bad = false;
            return bad ? { kind: "text", text: 1n } : ui.text("fine");
        });
        this.addCommand({ name: "Edit", run: editor => { this.bad = true; editor.text = "A, edited"; } });
        this.addCommand({ name: "Throw", run: editor => { editor.text = "half"; throw new Error("no"); } });
    "#, &[]);
    let outcome = bench.call(command(&bench, "Edit"), "A", 0..0);
    assert!(outcome.error.is_some() && outcome.edits.is_empty());
    let outcome = bench.tell("open", "B");
    assert!(outcome.error.is_none() && outcome.edits.is_empty(), "{:?}", outcome.edits);
    let outcome = bench.call(command(&bench, "Throw"), "A", 0..0);
    assert!(outcome.error.is_some() && outcome.edits.is_empty());
}

#[test]
fn changes_to_the_open_note_are_from_what_the_plugin_saw() {
    let bench = Bench::js(&["notes:read", "notes:write"], r#"
        this.registerEvent("setting", () => this.notes.write(this.note.path, "x"));
        this.addSetting({ key: "a", name: "A", default: 1 });
        this.addCommand({ name: "Write", run: editor => this.notes.write(editor.path, editor.text + "!") });
        this.addCommand({ name: "Twice", run: editor => {
            this.notes.edit(editor.path, text => text + "1");
            this.notes.edit(editor.path, text => text + "2");
        } });
        this.addCommand({ name: "Select", run: editor => { editor.selection = { from: 1.2, to: 99 }; } });
    "#, &[("Open", "")]);
    // The user has typed since the command began.
    bench.shared.lock().unwrap().open = Some(bench.open("old, typed"));
    let edit = |name: &str| {
        let outcome = bench.call(command(&bench, name), "old", 0..0);
        assert_eq!((outcome.error, outcome.edits.len()), (None, 1));
        outcome.edits.into_iter().next().unwrap()
    };
    let write = edit("Write");
    assert_eq!((&*write.base, write.text.as_str()), ("old", "old!"));
    let twice = edit("Twice");
    assert_eq!((&*twice.base, twice.text.as_str()), ("old, typed", "old, typed12"));
    let select = edit("Select");
    assert_eq!((select.text.as_str(), select.selection), ("old", Some(1..3)));
    // Like the other events, this one mustn't change it.
    let outcome = bench.set("a", json!(2));
    assert!(outcome.error.unwrap().contains("event") && outcome.edits.is_empty());
}

#[test]
fn half_an_emoji_does_no_harm() {
    let bench = Bench::js(&[], r#"
        this.addPanel("P", note => ui.text(note.text.slice(0, 1)));
        this.addCommand({ name: "Keep", run: editor => this.saveData({ years: "of work", cut: editor.text.slice(0, 1) }) });
        this.addCommand({ name: "Deep", run: () => { let deep = {}; for (let i = 0; i < 300; i++) deep = { deep }; this.saveData(deep); } });
    "#, &[]);
    let outcome = bench.call(command(&bench, "Keep"), "😀", 0..0);
    assert_eq!((outcome.error, text(outcome.panels.unwrap()[0].json())), (None, vec!["\u{fffd}".to_string()]));
    assert!(bench.call(command(&bench, "Deep"), "", 0..0).error.is_some());
    assert!(fs::read_to_string(bench.root.join("plugin/data.json")).unwrap().contains("of work"));
}

#[test]
fn what_the_user_wrote_is_kept_before_a_plugin_writes() {
    let bench = Bench::js(&["notes:read", "notes:write"], r#"
        const other = path => path.replace("Open", "Other");
        this.addCommand({ name: "Write", run: editor => this.notes.write(other(editor.path), editor.text) });
        this.addCommand({ name: "Create", run: () => this.notes.create("New") });
    "#, &[("Open", ""), ("Other", "first")]);
    let write = |text: &str| bench.call(command(&bench, "Write"), text, 0..0).error;
    let kept = || {
        let versions = crate::notes::versions(&bench.root.join("drafts"), &bench.path("Other"));
        versions.iter().map(|(_, path)| fs::read_to_string(path).unwrap()).collect::<Vec<_>>()
    };
    assert_eq!((write("1"), write("2")), (None, None));
    assert_eq!(kept(), ["first"]);
    fs::write(bench.path("Other"), "by the user").unwrap();
    assert_eq!(write("3"), None);
    assert_eq!(kept(), ["by the user", "first"]);
    // One that's gone doesn't come back.
    fs::remove_file(bench.path("Other")).unwrap();
    assert!(write("4").is_some() && !bench.path("Other").exists());
    // Without a folder there is no place for a new one.
    bench.shared.lock().unwrap().folder = PathBuf::new();
    assert!(bench.call(command(&bench, "Create"), "", 0..0).error.unwrap().contains("folder"));
}

#[test]
fn a_plugin_that_is_turned_off_stops_at_once() {
    let bench = Bench::js(&["notes:read"], r#"this.addCommand({ name: "Loop", run: () => { for (;;) try { this.notes.list(); } catch {} } });"#, &[]);
    bench.messages.send(Message::Call { call: command(&bench, "Loop"), note: bench.open(""), selection: 0..0 }).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    bench.stop.store(true, Ordering::Relaxed);
    let start = Instant::now();
    assert!(bench.hear().error.is_some());
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
}

#[test]
fn a_drawing_can_not_be_async() {
    let bench = Bench::js(&["notes:write"], r#"this.registerCodeBlock("x", async () => { await 0; this.notes.create("New"); });"#, &[]);
    let drawn = bench.draw("x", "").unwrap();
    assert!(text(drawn.json())[0].contains("async"));
    assert!(!bench.tell("change", "").wrote && !bench.path("New").exists());
}

#[test]
fn data_and_settings_survive_a_restart() {
    let source = r#"
        this.addSetting({ key: "size", name: "Size", default: 1 });
        this.addCommand({ name: "Keep", run: () => this.saveData({ n: (this.loadData()?.n ?? 0) + 1 }) });
        this.addCommand({ name: "Show", run: editor => editor.replaceSelection(`${this.settings.size} ${this.loadData()?.n}`) });
    "#;
    let bench = Bench::js(&[], source, &[]);
    assert_eq!(bench.run("Show", "|"), "1 undefined|");
    bench.run("Keep", "|");
    let settings = bench.set("size", json!(7)).registered.unwrap().settings;
    assert_eq!(settings[0].value, json!(7));
    let data = fs::read_to_string(bench.root.join("plugin/data.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&data).unwrap(), json!({ "settings": { "size": 7 }, "data": { "n": 1 } }));
}

#[test]
fn a_plugin_that_does_not_load_says_why() {
    for (source, why) in [("export default 1;", "extends Plugin"), ("export default class {", "main.js"), ("import 'fs';", "fs"), ("throw new Error('no');", "no")] {
        let bench = Bench::start(manifest(&[]), source, &[]);
        assert!(bench.first.stopped);
        assert!(bench.first.error.as_ref().unwrap().contains(why), "{source}: {:?}", bench.first.error);
    }
}

#[test]
fn text_tools() {
    let bench = Bench::store("text-tools", &[]);
    assert_eq!(bench.run("Sort lines", "---\nz: 1\n---\nb\nÄ\na\nC|\n"), "---\nz: 1\n---\n|a\nÄ\nb\nC|\n");
    assert_eq!(bench.run("Sort lines", "z\nc|\na\nb\n|a"), "z\n|a\nb\nc|\na");
    assert_eq!(bench.run("Sort lines", "|item 10\nitem 2|"), "|item 2\nitem 10|");
    // What's indented stays with the line above it, also after a blank line.
    assert_eq!(bench.run("Sort lines", "|- b\n  - z\n\n  - y\n- a|"), "|- a\n- b\n  - z\n\n  - y|");
    assert_eq!(bench.run("Reverse lines", "|- b\n  - z\n\n- a|"), "|- a\n\n- b\n  - z|");
    assert_eq!(bench.run("Remove duplicate lines", "|a\n\nb\na\n\nb"), "|a\n\nb\n|".to_string());
    assert_eq!(bench.run("Number lines", "|- a\n2) b|"), "|1. a\n2. b|");
    assert_eq!(bench.run("Change to Title Case", "|the straße of ü und TOWN|"), "|The Straße of Ü und Town|");
}

#[test]
fn statistics() {
    let bench = Bench::store("statistics", &[]);
    let panel = |outcome: Outcome| text(outcome.panels.unwrap()[0].json());
    assert_eq!(
        panel(bench.tell("change", "---\na: b\n---\nÜber - two\n- [ ] x\n- [x] y\n1. [X] z")),
        ["Words", "5", "Characters", "35", "Reading time", "< 1 min", "Tasks done", "2 of 3", "495 words to go"]
    );
    assert_eq!(panel(bench.set("goal", json!(0))).len(), 8);
    assert_eq!(panel(bench.tell("change", "---\n---\none two\n---\nthree"))[1], "3");
    // Slow patterns took more than their second for these.
    for text in ["─".repeat(20_000), "\n".repeat(30_000)] {
        assert_eq!(bench.tell("change", &text).error, None);
    }
}

#[test]
fn calendar_opens_and_creates_daily_notes() {
    let bench = Bench::store("calendar", &[("Open", "")]);
    let panel = bench.tell("open", "").panels.unwrap().remove(0);
    let today = crate::notes::today();
    let day = today[8..].trim_start_matches('0');
    let id = click(panel.json(), &format!("•{day}")).unwrap();
    let outcome = bench.call(json!({ "kind": "click", "view": "panel 0", "click": id }), "", 0..0);
    assert_eq!(outcome.open, Some((bench.path(&today), None)));
    assert!(outcome.wrote && bench.path(&today).exists());
    // A click on what was drawn before does nothing.
    assert_eq!(bench.call(json!({ "kind": "click", "view": "panel 0", "click": id }), "", 0..0).open, None);
    let panel = &outcome.panels.unwrap()[0];
    let id = click(panel.json(), "›").unwrap();
    let days = |json: &Value| text(json).iter().filter(|text| text.trim_start_matches('•').parse::<u32>().is_ok()).count();
    assert!((28..=31).contains(&days(panel.json())));
    let _ = id;
}

#[test]
fn tasks_are_listed_and_ticked_in_their_note() {
    let bench = Bench::store("tasks", &[("Open", ""), ("Work", "# Work\n- [ ] Call Ann\n- [x] Done\n  * [ ] Write"), ("Home", "1. [ ] Clean\n- [ ] "), ("Marks", "- [ ] Explain [x]")]);
    let drawn = bench.draw("tasks", "").unwrap();
    assert_eq!(text(drawn.json()), ["Work", "Call Ann", "Write", "Home", "Clean", "Marks", "Explain [x]"]);
    assert_eq!(text(bench.draw("tasks", "done").unwrap().json()), ["Work", "Done"]);
    assert_eq!(text(bench.draw("tasks", "all\nhome").unwrap().json()), ["Home", "Clean"]);
    assert_eq!(text(bench.draw("tasks", "limit 1").unwrap().json()), ["Work", "Call Ann", "and 3 more"]);
    let drawn = bench.draw("tasks", "").unwrap();
    // The note changed since: the task is one line further down.
    fs::write(bench.path("Work"), "# Work\n\n- [ ] Call Ann\n- [x] Done").unwrap();
    let id = click(drawn.json(), "Call Ann").unwrap();
    let outcome = bench.call(json!({ "kind": "click", "view": "1", "click": id }), "", 0..0);
    assert_eq!((outcome.error, outcome.wrote, outcome.refresh), (None, true, true));
    assert_eq!(fs::read_to_string(bench.path("Work")).unwrap(), "# Work\n\n- [x] Call Ann\n- [x] Done");
}

#[test]
fn tasks_in_code_and_templates_are_left_out() {
    let bench = Bench::store("tasks", &[
        ("Open", ""),
        ("Work", "- [ ] a\n```md\n- [ ] code\n```\n- [ ] b\n- ~~~\n  - [ ] code\n  ~~~\n- [ ] ```c```\n```x``` y\n- [ ] d"),
        ("Templates/Day", "- [ ] Plan"),
        ("Templates 2/Day", "- [ ] Kept"),
    ]);
    assert_eq!(text(bench.draw("tasks", "").unwrap().json()), ["Work", "a", "b", "```c```", "d", "Day", "Kept"]);
    bench.set("skip", json!("Work, templates 2/"));
    assert_eq!(text(bench.draw("tasks", "").unwrap().json()), ["Work", "a", "b", "```c```", "d", "Day", "Plan"]);
}

#[test]
fn tasks_are_due_on_a_date() {
    let clock = Bench::js(&[], "this.registerCodeBlock('day', days => {
        const now = new Date();
        const date = new Date(Date.UTC(now.getFullYear(), now.getMonth(), now.getDate() + Number(days)));
        return date.toISOString().slice(0, 10);
    });", &[]);
    let day = |days: i64| text(clock.draw("day", &days.to_string()).unwrap().json()).remove(0);
    let (past, today, soon, last, later) = (day(-1), crate::notes::today(), day(2), day(6), day(7));
    let work = format!("- [ ] none\n- [ ] later @{later}\n- [ ] soon @{soon}\n- [ ] past @{past}.\n- [x] done @{past}\n- [ ] me@{past} @2026-13-01");
    let home = format!("- [ ] last @{last}\n- [ ] now @{today}");
    let bench = Bench::store("tasks", &[("Open", ""), ("Work", &work), ("Home", &home)]);
    let list = |source: &str| text(bench.draw("tasks", source).unwrap().json());
    let (past_label, today_label) = (format!("past @{past}. (overdue)"), format!("now @{today} (today)"));
    let (soon, last, later) = (format!("soon @{soon}"), format!("last @{last}"), format!("later @{later}"));
    assert_eq!(list("overdue"), ["Work", &past_label]);
    assert_eq!(list("today"), ["Home", &today_label]);
    assert_eq!(list("week"), ["Home", &today_label, "Work", &soon, "Home", &last]);
    assert_eq!(list("overdue\ntoday"), ["Work", &past_label, "Home", &today_label]);
    assert_eq!(list("done\noverdue"), ["Work", &format!("done @{past}")]);
    let mail = format!("me@{past} @2026-13-01");
    assert_eq!(list(""), ["Work", &past_label, "Home", &today_label, "Work", &soon, "Home", &last, "Work", &later, "none", &mail]);
    // The label isn't the task's text: ticking still finds it.
    let id = click(bench.draw("tasks", "overdue").unwrap().json(), &past_label).unwrap();
    assert_eq!(bench.call(json!({ "kind": "click", "view": "1", "click": id }), "", 0..0).error, None);
    assert_eq!(fs::read_to_string(bench.path("Work")).unwrap(), work.replace("- [ ] past", "- [x] past"));
}

#[test]
fn a_task_in_the_open_note_changes_in_the_editor() {
    let bench = Bench::store("tasks", &[("Open", "old")]);
    bench.tell("change", "- [ ] a");
    // The engine only sees the open note's text through what's shared.
    let outcome = bench.call(json!({ "kind": "command", "index": 0 }), "- [ ] a", 7..7);
    assert_eq!(outcome.edits[0].text, "- [ ] a\n```tasks\nopen\n```\n");
    assert_eq!(fs::read_to_string(bench.path("Open")).unwrap(), "old");
}

#[test]
fn note_table_filters_and_sorts() {
    let bench = Bench::store("note-table", &[
        ("Open", ""),
        ("Projects/A", "---\nstatus: open\ndue: 2026-03-01\nsize: 10\n---"),
        ("Projects/Sub/B", "---\nStatus: Open\ndue: 2026-01-01\nsize: 9\ntags: [x, y]\n---"),
        ("Projects/C", "---\nstatus: done\n---"),
        ("Projectsville/D", "---\nstatus: open\n---"),
    ]);
    let table = |source: &str| bench.draw("notes", source).map(|drawn| text(drawn.json())).unwrap();
    assert_eq!(table("folder: projects\nwhere: status = open\ncolumns: due, tags\nsort: due"), ["Note", "due", "tags", "B", "2026-01-01", "x, y", "A", "2026-03-01", ""]);
    assert_eq!(table("folder: Projects\ncolumns: size\nsort: size desc"), ["Note", "size", "A", "10", "B", "9", "C", ""]);
    assert_eq!(table("where: size >= 9.5"), ["Note", "A"]);
    assert_eq!(table("where: tags contains y"), ["Note", "B"]);
    assert_eq!(table("where: status != open\nwhere: status != "), ["Note", "C"]);
    assert_eq!(table("nonsense"), ["“nonsense” isn't folder:, where:, columns:, sort: or limit:"]);
}

#[test]
fn charts() {
    let bench = Bench::store("charts", &[]);
    for source in ["Mon: 5\nTue: -8.5", "line\ntitle: <T>\na: 1\nb: 1\nc: 0", "pie\na & b: 1", "pie\na: 1\nb: 3", "bar\na: 0", "x: 0.0001", "x: 1000000", "x: 5,5"] {
        let drawn = bench.draw("chart", source).unwrap();
        let picture = drawn.json()["children"].as_array().unwrap().last().unwrap();
        assert_eq!(picture["kind"], "svg");
        let svg = picture["source"].as_str().unwrap();
        assert!(!svg.contains("NaN") && !svg.contains("Infinity") && !svg.contains("undefined"), "{source}: {svg}");
        assert!(crate::diagram::rasterize(svg, 2048.).is_some(), "{source}: {svg}");
    }
    assert_eq!(text(bench.draw("chart", "pie\na: -1").unwrap().json()), ["A pie needs numbers above 0"]);
    assert_eq!(text(bench.draw("chart", "a: 1,250").unwrap().json()), ["“1,250” could be 1250 or 1.250: write it like one of these"]);
    let pie = bench.draw("chart", "pie\na: 1\nb: 1\nc: 1\nd: 1\ne: 1\nf: 1\ng: 1").unwrap();
    let svg = pie.json()["children"][1]["source"].as_str().unwrap();
    let shades: std::collections::HashSet<_> = svg.split("fill-opacity=\"").skip(1).map(|rest| rest.split('"').next()).collect();
    assert_eq!(shades.len(), 7);
}

#[test]
fn templates_become_commands() {
    let bench = Bench::store("templates", &[("Open", ""), ("Templates/Meeting", "# {{title}} {{date}}\n{{ cursor }}\n{{other}} {{selection}}")]);
    let commands = bench.tell("open", "").registered.unwrap().commands;
    assert_eq!(commands, ["Insert Meeting"]);
    let outcome = bench.call(json!({ "kind": "command", "index": 0 }), "ab", 1..2);
    let edit = &outcome.edits[0];
    let today = crate::notes::today();
    assert_eq!(edit.text, format!("a# Open {today}\n\n{{{{other}}}} b"));
    assert_eq!(edit.selection, Some(19..19));
}

#[test]
fn a_templates_properties_join_the_notes_own() {
    let template = "---\nstatus: open\ntags:\n  - a\n# Why\ndue: {{date}}\n---\n# {{title}}\n";
    let bench = Bench::store("templates", &[("Open", ""), ("Templates/A", template), ("Templates/B", "---\nnext: {{cursor}}\n---\n"), ("Templates/C", "---\nRule\n---\n")]);
    bench.tell("open", "");
    let today = crate::notes::today();
    let insert = |index: usize, text: &str, at: usize| {
        let outcome = bench.call(json!({ "kind": "command", "index": index }), text, at..at);
        assert_eq!(outcome.error, None);
        let edit = outcome.edits.into_iter().next().unwrap();
        let caret = edit.selection.unwrap().start;
        format!("{}|{}", &edit.text[..caret], &edit.text[caret..])
    };
    let all = format!("---\nstatus: open\ntags:\n  - a\n# Why\ndue: {today}\n---\n");
    assert_eq!(insert(0, "", 0), format!("{all}# Open\n|"));
    assert_eq!(insert(0, "Intro\nEnd", 6), format!("{all}Intro\n# Open\n|End"));
    let own = "---\nTags: [b]\nstatus: done\n---";
    let joined = format!("---\nTags: [b]\nstatus: done\ndue: {today}\n---\n");
    assert_eq!(insert(0, own, own.len()), format!("{joined}# Open\n|"));
    // Nothing goes above the front matter, which would end it.
    assert_eq!(insert(0, &format!("{own}\nText"), 0), format!("{joined}# Open\n|Text"));
    assert_eq!(insert(1, "Text", 4), "---\nnext: |\n---\nText");
    // Only lines, no properties.
    assert_eq!(insert(2, "Text\n", 5), "Text\n---\nRule\n---\n|");
}

#[test]
fn highlighter_finds_words_and_repeats() {
    let bench = Bench::store("highlighter", &[]);
    let found = |outcome: Outcome| {
        let (text, found) = outcome.highlights.unwrap();
        found.into_iter().map(|(range, style)| (text[range].to_string(), style)).collect::<Vec<_>>()
    };
    let text = "ä TODO: fix. TODOS\nA garden is a Garden.";
    assert_eq!(found(bench.tell("change", text)), [("TODO".to_string(), Highlight::Background)]);
    bench.set("words", json!(""));
    bench.set("repeats", json!(true));
    assert_eq!(found(bench.tell("change", text)), [("garden".to_string(), Highlight::Underline), ("Garden".to_string(), Highlight::Underline)]);
    bench.set("repeats", json!(false));
    bench.set("words", json!("foo, foo bar"));
    let text = "ä Foo bar `foo` ``a ` foo`` ```foo``` foo\n- ```\n  foo\n  ```\n> ~~~\n> foo\n> ~~~\nFOO ` foo\n```\nfoo";
    assert_eq!(found(bench.tell("change", text)), ["Foo bar", "foo", "FOO", "foo"].map(|word| (word.to_string(), Highlight::Background)));
}

#[test]
fn link_titles_fetches_pages() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let mut request = [0; 2048];
            let read = stream.read(&mut request).unwrap();
            let found = String::from_utf8_lossy(&request[..read]).starts_with("GET /page");
            let body = "<html><title>\n A &amp; [B] &#8211; ü</title>";
            let status = if found { "200 OK" } else { "404 Not Found" };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let bench = Bench::store("link-titles", &[]);
    let url = format!("http://127.0.0.1:{port}");
    let text = format!("|See {url}/page. Not [x]({url}/page), `{url}/page` or {url}/gone");
    let expected = format!("See [A & B – ü]({url}/page). Not [x]({url}/page), `{url}/page` or {url}/gone|");
    assert_eq!(bench.run("Add titles to the selected links, or to all", &text), expected);
    // None of these is a bare link.
    let page = format!("{url}/page");
    let text = format!("|---\nurl: {page}\n---\n[{page}]({page})\n\n[1]: {page}\n\n~~~\n{page}\n~~~\n\n    {page}\n\n```\n{page}\n");
    assert_eq!(bench.run("Add titles to the selected links, or to all", &text), text);
}
