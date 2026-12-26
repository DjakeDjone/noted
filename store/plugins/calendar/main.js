const MONTHS = "January February March April May June July August September October November December".split(" ");
const iso = (year, month, day) => `${year}-${String(month + 1).padStart(2, "0")}-${String(day).padStart(2, "0")}`;

export default class extends Plugin {
  onload() {
    this.addSetting({ key: "monday", name: "Weeks start on Monday", default: true });
    const now = new Date();
    this.year = now.getFullYear();
    this.month = now.getMonth();
    this.addPanel("Calendar", note => this.draw(note));
    this.addCommand({ name: "Open yesterday's note", run: () => this.openDay(-1) });
    this.addCommand({ name: "Open tomorrow's note", run: () => this.openDay(1) });
  }

  // The same names as Noted's own “Today's note”.
  openDay(days) {
    const day = new Date();
    day.setDate(day.getDate() + days);
    this.openDate(iso(day.getFullYear(), day.getMonth(), day.getDate()));
  }

  openDate(name) {
    const found = this.notes.list().find(note => note.name === name);
    this.open(found ? found.path : this.notes.create(name, ""));
  }

  turn(by) {
    const date = new Date(this.year, this.month + by, 1);
    [this.year, this.month] = [date.getFullYear(), date.getMonth()];
  }

  draw(note) {
    const now = new Date();
    const today = iso(now.getFullYear(), now.getMonth(), now.getDate());
    const written = new Set(this.notes.list().map(other => other.name));
    const first = this.settings.monday ? 1 : 0;
    const blank = (new Date(this.year, this.month, 1).getDay() - first + 7) % 7;
    const days = new Date(this.year, this.month + 1, 0).getDate();
    const names = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];
    return ui.column(
      ui.row(
        ui.button("‹", () => this.turn(-1)),
        ui.button(`${MONTHS[this.month]} ${this.year}`, () => [this.year, this.month] = [new Date().getFullYear(), new Date().getMonth()]),
        ui.button("›", () => this.turn(1)),
      ),
      ui.grid(7,
        names.map((_, ix) => ui.text(names[(ix + first) % 7], { muted: true })),
        Array.from({ length: blank }, () => ui.text("")),
        Array.from({ length: days }, (_, ix) => {
          const name = iso(this.year, this.month, ix + 1);
          const label = name === today ? `•${ix + 1}` : `${ix + 1}`;
          return ui.button(label, () => this.openDate(name), { active: note.name === name, muted: !written.has(name) && name !== today });
        }),
      ),
    );
  }
}
