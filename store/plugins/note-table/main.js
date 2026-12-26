// ```notes
// folder: Projects
// where: status = open       also !=, <, >, <=, >= and contains; one per line, all must hold
// columns: status, due
// sort: due                  or: sort: due desc
// limit: 20
// ```
const OPERATORS = {
  "=": (a, b) => a === b,
  "!=": (a, b) => a !== b,
  "<": (a, b) => a !== "" && compare(a, b) < 0,
  ">": (a, b) => a !== "" && compare(a, b) > 0,
  "<=": (a, b) => a !== "" && compare(a, b) <= 0,
  ">=": (a, b) => a !== "" && compare(a, b) >= 0,
  contains: (a, b) => a.includes(b),
};

// Numbers by value, everything else, and so dates like 2024-05-31, as text.
const compare = (a, b) => (a !== "" && b !== "" && !isNaN(a) && !isNaN(b) ? a - b : a < b ? -1 : a > b ? 1 : 0);

const shown = (note, column) => {
  if (column === "name") return note.name;
  if (column === "folder") return note.folder;
  const key = Object.keys(note.properties).find(key => key.toLowerCase() === column.toLowerCase());
  return key === undefined ? "" : [note.properties[key]].flat().join(", ");
};
const value = (note, column) => shown(note, column).toLowerCase();

export default class extends Plugin {
  onload() {
    this.registerCodeBlock("notes", source => this.draw(source));
    this.addCommand({
      name: "Insert a table of notes",
      run: editor => editor.replaceSelection("\n```notes\nfolder: \ncolumns: status, due\nsort: due\n```\n"),
    });
  }

  draw(source) {
    let [folder, columns, order, limit] = ["", [], ["name", 1], 200];
    const conditions = [];
    for (const line of source.split("\n").filter(line => line.trim())) {
      const [, key, rest] = /^\s*(\w+)\s*:\s*(.*?)\s*$/.exec(line) ?? [];
      if (key === "folder") folder = rest.replace(/^\/|\/$/g, "").toLowerCase();
      else if (key === "columns") columns = rest.split(",").map(column => column.trim()).filter(Boolean);
      else if (key === "sort") order = [rest.replace(/ desc$/, ""), / desc$/.test(rest) ? -1 : 1];
      else if (key === "limit") limit = Number(rest) || limit;
      else if (key === "where") {
        const [, column, operator, wanted] = /^(.+?)\s*(!=|<=|>=|=|<|>|\scontains\s)\s*(.*)$/.exec(rest) ?? [];
        if (!column) throw new Error(`Can't read “${rest}”: write it like “status = open”`);
        conditions.push(note => OPERATORS[operator.trim()](value(note, column.trim()), wanted.toLowerCase()));
      } else throw new Error(`“${line.trim()}” isn't folder:, where:, columns:, sort: or limit:`);
    }
    const notes = this.notes.properties()
      .filter(note => !note.draft)
      .filter(note => !folder || `${note.folder}/`.toLowerCase().startsWith(`${folder}/`))
      .filter(note => conditions.every(holds => holds(note)))
      // Notes without the property go last, whichever the order.
      .sort((a, b) => {
        const [x, y] = [value(a, order[0]), value(b, order[0])];
        return x === "" || y === "" ? (x === "") - (y === "") : compare(x, y) * order[1];
      });
    if (notes.length === 0) return ui.text("No notes", { muted: true });
    return ui.column(
      ui.table(["Note", ...columns], notes.slice(0, limit).map(note => [
        ui.link(note.name, () => this.open(note.path)),
        ...columns.map(column => shown(note, column)),
      ])),
      notes.length > limit && ui.text(`and ${notes.length - limit} more`, { muted: true }),
    );
  }
}
