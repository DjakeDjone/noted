const FRONT = /^---[ \t]*\n((?:[^\n]*\n)*?)(?:---|\.\.\.)[ \t]*(?:\n|$)/;
// A note's properties, each with the lines that belong to it.
const properties = text => (FRONT.exec(text)?.[1] ?? "").split(/^(?=[^\s#-][^\n:]*:)/m).filter(Boolean);
const key = property => /^([^\s#-][^\n:]*):/.exec(property)?.[1].trim().toLowerCase();
// Stands for {{cursor}}, where the caret goes, until the text is put together.
const CARET = "\0";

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
      cursor: CARET,
    };
    // Both notes' properties become one front matter. The note's own win.
    let body = this.notes.read(template.path).replace(/\{\{\s*(\w+)\s*\}\}/g, (all, name) => values[name.toLowerCase()] ?? all);
    let { text, selection: { from, to } } = editor;
    let front = "";
    const added = properties(body);
    if (added.some(key)) {
      const own = FRONT.exec(text)?.[0] ?? "";
      const known = properties(own).map(key);
      front = `---\n${[...properties(own), ...added.filter(property => !known.includes(key(property)))].join("")}---\n`;
      body = body.replace(FRONT, "");
      text = text.slice(own.length);
      from = Math.max(from - own.length, 0);
      to = Math.max(to - own.length, 0);
    }
    if (!`${front}${body}`.includes(CARET)) body += CARET;
    text = front + text.slice(0, from) + body + text.slice(to);
    const caret = text.indexOf(CARET);
    editor.text = text.replaceAll(CARET, "");
    editor.selection = { from: caret, to: caret };
  }
}
