// What plugins see: the `Plugin` class and `ui`. Runs in each plugin's engine before the plugin does.
// src/plugins/engine.rs calls the object this returns, and passes text in and out as JSON.
(host => {
  // Half an emoji, as slicing text can leave, isn't text Noted could read.
  const stringify = value => JSON.stringify(value, (_, value) => (typeof value === "string" ? value.toWellFormed() : value));
  const call = (name, ...args) => {
    const { ok, error } = JSON.parse(host(name, stringify(args)));
    if (error !== undefined) throw new Error(error);
    return ok;
  };
  const changing = name => (...args) => {
    if (drawing) throw new Error(`Can't call ${name} while drawing; do it in a command, an event or a click`);
    return call(name, ...args);
  };

  const commands = [], events = {}, blocks = {}, panels = [], settings = [], highlighters = [];
  let stored = {}, note = null, editor = null, selected = null, answer = null, drawing = null, id = 0;
  // Collected while the plugin runs, and sent to Noted in one piece at the end.
  let out = {}, registered = false, redraw = false;
  // What a click runs, by view and then by id. Ids are never reused, so a click on an outdated view does nothing.
  const clicks = new Map();

  const on = run => {
    if (!drawing) throw new Error("ui is for drawing a panel or a code block");
    if (typeof run !== "function") return null;
    drawing.set(++id, run);
    return id;
  };
  const node = value => (value !== null && typeof value === "object" ? value : ui.text(value ?? ""));
  const nodes = children => children.flat(Infinity).filter(child => child !== null && child !== undefined && child !== false).map(node);
  const ui = Object.freeze({
    text: (text, { bold = false, muted = false, heading = false } = {}) => ({ kind: "text", text: String(text), bold, muted, heading }),
    button: (label, onClick, { active = false, muted = false } = {}) => ({ kind: "button", label: String(label), active, muted, click: on(onClick) }),
    link: (label, onClick) => ({ kind: "link", label: String(label), click: on(onClick) }),
    checkbox: (checked, label, onClick) => ({ kind: "checkbox", checked: !!checked, label: String(label), click: on(onClick) }),
    progress: value => ({ kind: "progress", value: Number(value) || 0 }),
    row: (...children) => ({ kind: "row", children: nodes(children) }),
    column: (...children) => ({ kind: "column", children: nodes(children) }),
    grid: (columns, ...children) => ({ kind: "grid", columns, children: nodes(children) }),
    table: (header, rows) => ({ kind: "table", header: nodes(header), rows: rows.map(nodes) }),
    svg: source => ({ kind: "svg", source: String(source) }),
    colors: {},
  });

  // The open note as a command sees it. Changes go to Noted as one undo step once the command is done.
  class Editor {
    constructor(note, [from, to]) {
      Object.assign(this, { path: note.path, name: note.name, text: note.text, selection: { from, to } });
    }
    getSelection() {
      return this.text.slice(this.selection.from, this.selection.to);
    }
    replaceSelection(text) {
      this.replaceRange(text, this.selection.from, this.selection.to);
    }
    replaceRange(text, from, to = from) {
      this.text = this.text.slice(0, from) + text + this.text.slice(to);
      this.selection = { from: from + String(text).length, to: from + String(text).length };
    }
  }

  const notes = Object.freeze({
    list: () => call("list"),
    read: path => call("read", path),
    search: text => call("search", String(text)),
    properties: () => call("properties"),
    write: changing("write"),
    create: changing("create"),
    edit: (path, change) => notes.write(path, change(notes.read(path))),
  });

  class Plugin {
    settings = {};
    notes = notes;
    get note() {
      return note;
    }
    onload() {}
    addCommand({ name, run }) {
      commands.push({ name: String(name), run });
      registered = true;
    }
    clearCommands() {
      commands.length = 0;
      registered = true;
    }
    registerEvent(name, run) {
      if (!["open", "change", "save", "rename", "setting"].includes(name)) throw new Error(`There is no “${name}” event`);
      (events[name] ??= []).push(run);
    }
    registerCodeBlock(language, draw) {
      blocks[language] = draw;
      registered = true;
    }
    registerHighlighter(find) {
      highlighters.push(find);
    }
    addPanel(title, draw) {
      panels.push({ title: String(title), draw });
      registered = true;
    }
    addSetting({ key, name, description = "", default: value }) {
      settings.push({ key, name: String(name), description: String(description), type: typeof value });
      this.settings[key] = stored.settings?.[key] ?? value;
      registered = true;
    }
    loadData() {
      return stored.data ?? null;
    }
    saveData(data) {
      stored.data = data;
      changing("store")(stored);
    }
    fetch(url, options = {}) {
      const response = changing("fetch")(String(url), options);
      return { ...response, ok: response.status >= 200 && response.status < 300, json: () => JSON.parse(response.text) };
    }
    notice(text) {
      out.notice = String(text);
    }
    open(path, line = null) {
      out.open = { path, line };
    }
    ask(question, run, value = "") {
      out.ask = { question: String(question), value: String(value) };
      answer = run;
    }
    refresh() {
      redraw = true;
    }
  }
  let plugin = null;

  const fail = error => {
    const where = /main\.js:(\d+)/.exec(error?.stack ?? "");
    out.error ??= `${error?.message ?? error}${where ? ` (main.js, line ${where[1]})` : ""}`;
  };
  // Runs a plugin's function, async or not. The API never waits, so every promise settles by `finish`.
  const run = (f, ...args) => {
    try {
      Promise.resolve(f.apply(plugin, args)).catch(fail);
    } catch (error) {
      fail(error);
    }
  };
  // `drawing` stays set until the next message, so that nothing a drawing left behind can change notes.
  const draw = (view, f, ...args) => {
    drawing = new Map();
    try {
      const drawn = node(f.apply(plugin, args));
      if (drawn instanceof Promise) throw new Error("A drawing can't be async; the API never waits anyway");
      clicks.delete(view);
      clicks.set(view, drawing);
      // Blocks that were edited or deleted since.
      if (clicks.size > 200) clicks.delete(clicks.keys().next().value);
      return drawn;
    } catch (error) {
      return { kind: "text", text: `${error?.message ?? error}`, error: true };
    }
  };

  const start = message => {
    // Whatever a message that failed or took too long has left mustn't go to the note that's open now.
    [out, editor, drawing] = [{}, null, null];
    if (message.note) note = message.note;
    if (message.selection) {
      editor = new Editor(note, message.selection);
      selected = { ...editor.selection };
    }
    if (message.colors) Object.assign(ui.colors, message.colors);
  };

  globalThis.Plugin = Plugin;
  globalThis.ui = ui;
  globalThis.console = { log: (...args) => host("log", stringify([args.map(String).join(" ")])) };

  return {
    load(PluginClass, json) {
      stored = JSON.parse(json) ?? {};
      if (typeof PluginClass !== "function" || !(PluginClass.prototype instanceof Plugin)) {
        return fail(new Error("main.js must have `export default class extends Plugin`"));
      }
      try {
        plugin = new PluginClass();
      } catch (error) {
        return fail(error);
      }
      registered = true;
      run(plugin.onload);
    },
    handle(json) {
      const message = JSON.parse(json);
      start(message);
      redraw = message.kind !== "command";
      switch (message.kind) {
        case "note":
          for (const f of events[message.event] ?? []) run(f, note, message.from);
          break;
        case "command":
          redraw = true;
          if (commands[message.index]) run(commands[message.index].run, editor);
          break;
        case "click": {
          const f = clicks.get(message.view)?.get(message.click);
          if (f) run(f, editor);
          break;
        }
        case "answer": {
          const f = answer;
          answer = null;
          if (f) run(f, message.value, editor);
          break;
        }
        case "setting":
          (stored.settings ??= {})[message.key] = message.value;
          plugin.settings[message.key] = message.value;
          call("store", stored);
          registered = true;
          for (const f of events.setting ?? []) run(f, message.key);
          break;
      }
    },
    draw(json) {
      const message = JSON.parse(json);
      start(message);
      const f = blocks[message.language];
      return stringify(f ? draw(message.view, f, message.source) : null);
    },
    finish() {
      if (editor && !out.error) {
        const text = String(editor.text);
        const at = offset => Math.min(Math.max(Math.round(offset) || 0, 0), text.length);
        const [from, to] = [at(editor.selection?.from), at(editor.selection?.to)];
        if (text !== note.text || from !== selected.from || to !== selected.to) out.edit = { text, from, to };
        note = { ...note, text };
      }
      editor = null;
      if (registered) {
        out.registered = {
          commands: commands.map(command => command.name),
          blocks: Object.keys(blocks),
          panels: panels.map(panel => panel.title),
          settings: settings.map(setting => ({ ...setting, value: plugin?.settings[setting.key] })),
        };
      }
      if (note && plugin && (redraw || registered)) {
        out.panels = panels.map((panel, index) => draw(`panel ${index}`, panel.draw, note));
        if (highlighters.length > 0) {
          try {
            out.highlights = highlighters.flatMap(find => [...find.call(plugin, note.text)]);
          } catch (error) {
            fail(error);
          }
        }
      }
      const json = stringify(out);
      [out, registered, redraw] = [{}, false, false];
      return json;
    },
  };
})
