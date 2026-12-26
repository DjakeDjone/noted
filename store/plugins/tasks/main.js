// ```tasks
// open              open (the default), done or all
// project x         any other line is text the task or its note's name has to contain
// limit 20
// ```
const TASK = /^(\s*(?:[-*+]|\d+[.)])\s+\[)([ xX])(\]\s+)(.*)$/;

export default class extends Plugin {
  onload() {
    this.registerCodeBlock("tasks", source => this.draw(source));
    this.addCommand({ name: "Insert a list of open tasks", run: editor => editor.replaceSelection("\n```tasks\nopen\n```\n") });
  }

  toggle(task) {
    this.notes.edit(task.path, text => {
      const lines = text.split("\n");
      // It may have moved since it was drawn.
      const at = lines[task.line - 1] === task.text ? task.line - 1 : lines.indexOf(task.text);
      if (at < 0) throw new Error(`“${task.label}” isn't in “${task.name}” anymore`);
      lines[at] = lines[at].replace(TASK, (_, before, mark, after, label) => before + (mark === " " ? "x" : " ") + after + label);
      return lines.join("\n");
    });
  }

  draw(source) {
    let [state, limit] = ["open", 100];
    const words = [];
    for (const line of source.split("\n").map(line => line.trim().toLowerCase()).filter(Boolean)) {
      const count = /^limit (\d+)$/.exec(line);
      if (["open", "done", "all"].includes(line)) state = line;
      else if (count) limit = Number(count[1]);
      else words.push(line);
    }
    const found = [];
    // A task that has both marks in it is found twice.
    const lines = new Map(["[ ]", "[x]"].flatMap(mark => this.notes.search(mark)).map(line => [`${line.path}:${line.line}`, line]));
    for (const line of lines.values()) {
      const task = TASK.exec(line.text);
      if (!task || !task[4].trim()) continue;
      const done = task[2] !== " ";
      const about = `${task[4]} ${line.name}`.toLowerCase();
      if ((state === "all" || done === (state === "done")) && words.every(word => about.includes(word))) {
        found.push({ ...line, done, label: task[4] });
      }
    }
    if (found.length === 0) return ui.text(state === "done" ? "No tasks done" : "No tasks", { muted: true });
    const notes = Map.groupBy(found.slice(0, limit), task => task.path);
    return ui.column(
      [...notes.values()].map(tasks => ui.column(
        ui.link(tasks[0].name, () => this.open(tasks[0].path, tasks[0].line)),
        tasks.map(task => ui.checkbox(task.done, task.label, () => this.toggle(task))),
      )),
      found.length > limit && ui.text(`and ${found.length - limit} more`, { muted: true }),
    );
  }
}
