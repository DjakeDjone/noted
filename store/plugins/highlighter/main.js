// The commonest words of English and German, which are no style problem.
const COMMON = new Set(`about after again also because been before being between could does doing down during each
  every first from have having here into just like many more most much never only other over same should some such than
  that their them then there these they this those through under until very were what when where which while will with
  would your aber alle allem allen aller alles also auch beim bist dann dass deine dem denn dessen dich diese diesem
  diesen dieser dieses doch dort durch eine einem einen einer eines etwas euch gegen haben hatte hier ihre ihrem ihren
  immer jede jeden jeder jetzt kann keine mehr mein meine mich nach nicht noch oder ohne sehr sein seine seinem seinen
  sich sind sondern über unter viel vom weil wenn werden wird wurde zwischen`.split(/\s+/));
const NEAR = 250;
// Fenced code, up to its end or the note's, and code in a line.
const CODE = /^[ \t>]*(?:(?:[-*+]|\d+[.)])[ \t]+)*(`{3,}(?![^\n]*`)|~{3,})[\s\S]*?(?:^[ \t>]*\1[`~]*[ \t]*$|(?![\s\S]))|(?<!`)(`+)(?!`).+?(?<!`)\2(?!`)/gm;

export default class extends Plugin {
  onload() {
    this.addSetting({ key: "words", name: "Words to highlight", description: "With commas between them", default: "TODO, FIXME" });
    this.addSetting({ key: "repeats", name: "Underline repeated words", description: "Longer words used again soon after", default: false });
    this.registerHighlighter(text => this.find(text));
  }

  find(note) {
    const found = [];
    const text = note.replace(CODE, code => " ".repeat(code.length));
    const words = this.settings.words.split(",").map(word => word.trim()).filter(Boolean);
    // The first that fits is taken, which has to be the longest.
    words.sort((a, b) => b.length - a.length);
    if (words.length > 0) {
      const any = words.map(word => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|");
      for (const match of text.matchAll(new RegExp(`(?<![\\p{L}\\p{N}])(?:${any})(?![\\p{L}\\p{N}])`, "giu"))) {
        found.push({ from: match.index, to: match.index + match[0].length });
      }
    }
    if (this.settings.repeats) {
      const last = new Map();
      for (const match of text.matchAll(/(?<![\p{L}\p{N}/:.@#])\p{L}{5,}/gu)) {
        const word = match[0].toLowerCase();
        if (COMMON.has(word)) continue;
        const before = last.get(word);
        if (before && match.index - before.from < NEAR) {
          if (!before.marked) found.push({ from: before.from, to: before.to, style: "underline" });
          found.push({ from: match.index, to: match.index + match[0].length, style: "underline" });
        }
        last.set(word, { from: match.index, to: match.index + match[0].length, marked: !!before && match.index - before.from < NEAR });
      }
    }
    return found;
  }
}
