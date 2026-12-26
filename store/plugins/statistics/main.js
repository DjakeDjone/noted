export default class extends Plugin {
  onload() {
    this.addSetting({ key: "goal", name: "Word goal", description: "0 hides the goal", default: 500 });
    this.addPanel("Statistics", note => {
      const text = note.text.replace(/^---\n(?:[\s\S]*?\n)??(---|\.\.\.)(\n|$)/, "");
      const words = text.replace(/^[ \t]*(?:[-*+]|\d+[.)])[ \t]+(?:\[[ xX]\][ \t]+)?/gm, "").split(/\s+/).filter(word => /[\p{L}\p{N}]/u.test(word)).length;
      const tasks = text.match(/^[ \t]*(?:[-*+]|\d+[.)])[ \t]+\[[ xX]\]/gm) ?? [];
      const done = tasks.filter(task => !task.endsWith("[ ]")).length;
      const goal = this.settings.goal;
      const line = (name, value) => [ui.text(name, { muted: true }), ui.text(value)];
      return ui.column(
        ui.grid(2,
          line("Words", words),
          line("Characters", [...text].length),
          line("Reading time", words < 200 ? "< 1 min" : `${Math.round(words / 200)} min`),
          tasks.length > 0 && line("Tasks done", `${done} of ${tasks.length}`),
        ),
        goal > 0 && ui.progress(words / goal),
        goal > 0 && ui.text(words >= goal ? `Goal of ${goal} words reached` : `${goal - words} words to go`, { muted: true }),
      );
    });
  }
}
