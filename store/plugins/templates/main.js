export default class extends Plugin {
  onload() {
    this.addSetting({ key: "folder", name: "Templates folder", description: "Its name in the sidebar", default: "Templates" });
    this.known = null;
    for (const event of ["open", "save", "setting"]) this.registerEvent(event, () => this.list());
  }

  list() {
    const folder = this.settings.folder.replace(/^\/|\/$/g, "").toLowerCase();
    const templates = this.notes.list().filter(note => !note.draft && note.folder.toLowerCase() === folder);
    const names = templates.map(note => note.path).join("\n");
    if (names === this.known) return;
    this.known = names;
    this.clearCommands();
    for (const template of templates) {
      this.addCommand({ name: `Insert ${template.name}`, run: editor => this.insert(template, editor) });
    }
    if (templates.length === 0) {
      this.addCommand({ name: "How it works", run: () => this.notice(`Put notes in a folder called ${this.settings.folder}; each becomes a command`) });
    }
  }

  insert(template, editor) {
    const now = new Date();
    const two = number => String(number).padStart(2, "0");
    const values = {
      date: `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}`,
      time: `${two(now.getHours())}:${two(now.getMinutes())}`,
      title: editor.name,
      selection: editor.getSelection(),
    };
    const start = editor.selection.from;
    const text = this.notes.read(template.path).replace(/\{\{\s*(\w+)\s*\}\}/g, (all, name) => values[name.toLowerCase()] ?? all);
    // {{cursor}} is where the caret goes.
    const caret = text.search(/\{\{\s*cursor\s*\}\}/i);
    editor.replaceSelection(text.replace(/\{\{\s*cursor\s*\}\}/gi, ""));
    if (caret >= 0) editor.selection = { from: start + caret, to: start + caret };
  }
}
