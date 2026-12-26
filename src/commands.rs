//! Every command with a shortcut. The same table binds the keys and fills the Ctrl+K menu.

use crate::{
    AddFolder, CloseMenu, CollapseFolders, DeleteNote, ExpandFolders, ExportHtml, ExportPdf, FindInNote, GoToHeading, MoveNote, NewNote, NextNote, NoteHistory, OpenPath, PreviousNote, Quit, RenameNote, ReplaceInNote, Save,
    RemoveFolder, RevealNote, SaveAs, SortBy, SortNotes, ReloadPlugins, TodaysNote, ToggleGraph, TogglePanels, TogglePin, TogglePlugins, ToggleSettings, ToggleSidebar, ZoomIn, ZoomOut,
    editor::{self, DeleteLines, DuplicateLines, EditTable, Format, InsertImage, InsertLink, InsertTable, Kind, MoveLines, Redo, SelectAll, TableChange, ToggleTask, TurnInto, Undo},
    find, graph, palette,
    plugins::{Plugins, page},
    settings,
};
use gpui::{Action, App, KeyBinding, SharedString};

pub struct Command {
    pub name: SharedString,
    /// Empty for commands only the menu runs.
    pub keys: &'static str,
    pub action: Box<dyn Action>,
    binding: Option<KeyBinding>,
}

fn command(name: &'static str, keys: &'static str, action: impl Action, context: Option<&str>) -> Command {
    let boxed = action.boxed_clone();
    let binding = (!keys.is_empty()).then(|| KeyBinding::new(keys, action, context));
    Command { name: name.into(), keys, action: boxed, binding }
}

fn global(name: &'static str, keys: &'static str, action: impl Action) -> Command {
    command(name, keys, action, None)
}

/// Works in any text field.
fn text(name: &'static str, keys: &'static str, action: impl Action) -> Command {
    command(name, keys, action, Some(editor::TEXT))
}

fn note(name: &'static str, keys: &'static str, action: impl Action) -> Command {
    command(name, keys, action, Some(editor::NOTE))
}

/// Keys are letters, plain digits or named keys. Symbols and shifted digits sit in different
/// places on other keyboard layouts, except + and - for zooming, which every layout has.
pub fn all() -> Vec<Command> {
    vec![
        global("New note", "secondary-n", NewNote),
        global("Open file", "secondary-o", OpenPath),
        global("Add folder to the sidebar", "secondary-alt-o", AddFolder),
        global("Remove this folder from the sidebar", "", RemoveFolder),
        global("Save", "secondary-s", Save),
        global("Save as", "secondary-shift-s", SaveAs),
        global("Rename note", "f2", RenameNote),
        global("Move note to another folder", "secondary-shift-m", MoveNote),
        global("Delete note", "secondary-shift-delete", DeleteNote),
        global("Show note in file manager", "secondary-shift-r", RevealNote),
        global("Pin or unpin note", "secondary-shift-p", TogglePin),
        global("Earlier versions of this note", "secondary-shift-h", NoteHistory),
        global("Sort notes by name", "", SortNotes(SortBy::Name)),
        global("Sort notes by date modified", "", SortNotes(SortBy::Modified)),
        global("Sort notes by date created", "", SortNotes(SortBy::Created)),
        global("Sort notes by a property…", "", SortNotes(SortBy::Property)),
        global("Collapse all folders", "secondary-shift-c", CollapseFolders),
        global("Expand all folders", "secondary-shift-e", ExpandFolders),
        global("Today's note", "secondary-t", TodaysNote),
        global("Go to heading", "secondary-g", GoToHeading),
        global("Export as HTML", "", ExportHtml),
        global("Export as PDF", "", ExportPdf),
        global("Next note", "ctrl-tab", NextNote),
        global("Previous note", "ctrl-shift-tab", PreviousNote),
        global("Toggle sidebar", "secondary-b", ToggleSidebar),
        global("Graph view", "secondary-shift-g", ToggleGraph),
        global("Settings", "secondary-,", ToggleSettings),
        global("Plugins", "", TogglePlugins),
        global("Reload plugins", "", ReloadPlugins),
        global("Show or hide the plugins' panels", "secondary-shift-j", TogglePanels),
        global("Find in note", "secondary-f", FindInNote),
        global("Zoom in", "secondary-+", ZoomIn),
        global("Zoom out", "secondary--", ZoomOut),
        global("Replace in note", if cfg!(target_os = "macos") { "secondary-alt-f" } else { "secondary-h" }, ReplaceInNote),
        note("Bold", "secondary-shift-b", Format("**")),
        note("Italic", "secondary-i", Format("*")),
        note("Strikethrough", "secondary-shift-x", Format("~~")),
        note("Inline code", "secondary-e", Format("`")),
        note("Insert link", "secondary-l", InsertLink),
        note("Insert image", "secondary-shift-i", InsertImage),
        note("Insert table", "", InsertTable),
        note("Add table row", "", EditTable(TableChange::AddRow)),
        note("Add table column", "", EditTable(TableChange::AddColumn)),
        note("Delete table row", "", EditTable(TableChange::DeleteRow)),
        note("Delete table column", "", EditTable(TableChange::DeleteColumn)),
        note("Paragraph", "secondary-0", TurnInto(Kind::Paragraph)),
        note("Heading 1", "secondary-1", TurnInto(Kind::Heading(1))),
        note("Heading 2", "secondary-2", TurnInto(Kind::Heading(2))),
        note("Heading 3", "secondary-3", TurnInto(Kind::Heading(3))),
        note("Heading 4", "secondary-4", TurnInto(Kind::Heading(4))),
        note("Heading 5", "secondary-5", TurnInto(Kind::Heading(5))),
        note("Heading 6", "secondary-6", TurnInto(Kind::Heading(6))),
        note("Bulleted list", "secondary-shift-l", TurnInto(Kind::Bullets)),
        note("Numbered list", "secondary-shift-o", TurnInto(Kind::Numbers)),
        note("Task list", "secondary-shift-t", TurnInto(Kind::Tasks)),
        note("Quote", "secondary-shift-u", TurnInto(Kind::Quote)),
        note("Check or uncheck task", "secondary-enter", ToggleTask),
        note("Move line up", "alt-up", MoveLines { down: false }),
        note("Move line down", "alt-down", MoveLines { down: true }),
        note("Duplicate line", "secondary-shift-d", DuplicateLines),
        note("Delete line", "secondary-shift-k", DeleteLines),
        text("Select all", "secondary-a", SelectAll),
        text("Undo", "secondary-z", Undo),
        text("Redo", "secondary-shift-z", Redo),
        global("Quit", "secondary-q", Quit),
    ]
}

/// The commands of the plugins that are on. Only the menu runs them.
pub fn plugins(cx: &App) -> Vec<Command> {
    let commands = cx.try_global::<Plugins>().map(Plugins::commands).unwrap_or_default();
    commands.into_iter().map(|(name, action)| Command { name, keys: "", action: Box::new(action), binding: None }).collect()
}

pub fn bind_keys(cx: &mut App) {
    editor::bind_keys(cx);
    palette::bind_keys(cx);
    find::bind_keys(cx);
    settings::bind_keys(cx);
    graph::bind_keys(cx);
    page::bind_keys(cx);
    cx.bind_keys(all().into_iter().filter_map(|command| command.binding));
    // + is Shift+= on US keyboards.
    cx.bind_keys([KeyBinding::new("secondary-=", ZoomIn, None), KeyBinding::new("escape", CloseMenu, Some("Menu"))]);
}

/// The keys of a shortcut as people write them: `secondary-shift-k` is Ctrl, Shift, K.
pub fn labels(keys: &str) -> Vec<String> {
    if keys.is_empty() {
        return Vec::new();
    }
    let (modifiers, key) = match keys.strip_suffix("--") {
        Some(modifiers) => (modifiers, "-"),
        None => keys.rsplit_once('-').unwrap_or(("", keys)),
    };
    modifiers
        .split_terminator('-')
        .chain([key])
        .map(|key| match key {
            "secondary" if cfg!(target_os = "macos") => "Cmd".into(),
            "secondary" => "Ctrl".into(),
            key => key[..1].to_uppercase() + &key[1..],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_unique() {
        let mut keys: Vec<_> = all().iter().map(|command| command.keys).filter(|keys| !keys.is_empty()).collect();
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count);
        if !cfg!(target_os = "macos") {
            assert_eq!(labels("secondary-shift-k"), ["Ctrl", "Shift", "K"]);
            assert_eq!(labels("secondary--"), ["Ctrl", "-"]);
        }
    }
}
