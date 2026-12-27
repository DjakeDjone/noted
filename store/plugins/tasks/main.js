// ```tasks
// open              open (the default), done or all
// overdue           only tasks due before today; also today, and week for today and the six days after it.
//                   With several of these, one has to fit. A task is due on the date after an @: Call Ann @2026-12-31
// project x         any other line is text the task or its note's name has to contain
// limit 20
// ```
const TASK = /^(\s*(?:[-*+]|\d+[.)])\s+\[)([ xX])(\]\s+)(.*)$/;
const DUE = /(?<!\S)@(\d{4}-(?:0[1-9]|1[0-2])-(?:0[1-9]|[12]\d|3[01]))(?!\w)/;
// Fenced code, up to its end or the note's.
const CODE = /^[ \t]*(?:(?:[-*+]|\d+[.)])[ \t]+)*(`{3,}(?![^\n]*`)|~{3,})[\s\S]*?(?:^[ \t]*\1[`~]*[ \t]*$|(?![\s\S]))/gm;
// The note's lines, with those of code left empty.
const uncoded = text => text.replace(CODE, code => code.replace(/[^\n]+/g, "")).split("\n");

// The day in so many days, as written in a task.
const day = days => {
  const date = new Date();
  date.setDate(date.getDate() + days);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
};

export default class extends Plugin {
  onload() {
    this.addSetting({ key: "skip", name: "Folders to leave out", description: "With commas between them", default: "Templates" });
    this.registerCodeBlock("tasks", source => this.draw(source));
    this.addCommand({ name: "Insert a list of open tasks", run: editor => editor.replaceSelection("\n```tasks\nopen\n```\n") });
    this.addCommand({ name: "Insert a list of tasks due this week", run: editor => editor.replaceSelection("\n```tasks\noverdue\nweek\n```\n") });
  }

  toggle(task) {
    this.notes.edit(task.path, text => {
      const lines = text.split("\n");
      // It may have moved since it was drawn.
      const at = lines[task.line - 1] === task.text ? task.line - 1 : uncoded(text).indexOf(task.text);
      if (at < 0) throw new Error(`“${task.label}” isn't in “${task.name}” anymore`);
      lines[at] = lines[at].replace(TASK, (_, before, mark, after, label) => before + (mark === " " ? "x" : " ") + after + label);
      return lines.join("\n");
    });
  }

  draw(source) {
    let [state, limit] = ["open", 100];
    const [today, last] = [day(0), day(6)];
    const spans = { overdue: due => due < today, today: due => due === today, week: due => due >= today && due <= last };
    const [words, wanted] = [[], []];
    for (const line of source.split("\n").map(line => line.trim().toLowerCase()).filter(Boolean)) {
      const count = /^limit (\d+)$/.exec(line);
      if (["open", "done", "all"].includes(line)) state = line;
      else if (count) limit = Number(count[1]);
      else if (Object.hasOwn(spans, line)) wanted.push(spans[line]);
      else words.push(line);
    }
    const skipped = this.settings.skip.split(",").map(folder => folder.trim().replace(/^\/|\/$/g, "").toLowerCase()).filter(Boolean);
    const texts = new Map();
    const isCode = ({ path, line }) => {
      if (!texts.has(path)) texts.set(path, uncoded(this.notes.read(path)));
      return !texts.get(path)[line - 1];
    };
    const found = [];
    // A task that has both marks in it is found twice.
    const lines = new Map(["[ ]", "[x]"].flatMap(mark => this.notes.search(mark)).map(line => [`${line.path}:${line.line}`, line]));
    for (const line of lines.values()) {
      const task = TASK.exec(line.text);
      if (!task || !task[4].trim() || skipped.some(folder => `${line.folder}/`.toLowerCase().startsWith(`${folder}/`))) continue;
      const done = task[2] !== " ";
      const due = DUE.exec(task[4])?.[1];
      const about = `${task[4]} ${line.name}`.toLowerCase();
      if ((state === "all" || done === (state === "done")) && words.every(word => about.includes(word))
        && (wanted.length === 0 || (due && wanted.some(fits => fits(due)))) && !isCode(line)) {
        const when = done || !due ? "" : due < today ? " (overdue)" : due === today ? " (today)" : "";
        found.push({ ...line, done, due, label: task[4] + when });
      }
    }
    if (found.length === 0) return ui.text(state === "done" ? "No tasks done" : "No tasks", { muted: true });
    // By date and then by note, so a note comes again if another's task is due in between.
    const sorted = [...Map.groupBy(found, task => task.path).values()].flat()
      .sort((a, b) => (a.due === b.due ? 0 : !b.due || a.due < b.due ? -1 : 1));
    const groups = [];
    for (const task of sorted.slice(0, limit)) {
      if (groups.at(-1)?.[0].path === task.path) groups.at(-1).push(task);
      else groups.push([task]);
    }
    return ui.column(
      groups.map(tasks => ui.column(
        ui.link(tasks[0].name, () => this.open(tasks[0].path, tasks[0].line)),
        tasks.map(task => ui.checkbox(task.done, task.label, () => this.toggle(task))),
      )),
      found.length > limit && ui.text(`and ${found.length - limit} more`, { muted: true }),
    );
  }
}
