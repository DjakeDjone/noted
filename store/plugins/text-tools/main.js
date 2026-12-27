const small = new Set("a an and as at but by for in nor of on or the to up von und der die das".split(" "));

export default class extends Plugin {
  onload() {
    // Upper and lower case together, umlauts beside their vowels, and numbers by value.
    const key = line => line.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase().replace(/\d+/g, number => number.padStart(20, "0"));
    const order = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
    const sort = groups => groups.map(group => [key(group[0]), group]).sort(([a, [x]], [b, [y]]) => order(a, b) || order(x, y)).map(([, group]) => group);
    this.groups("Sort lines", sort);
    this.groups("Sort lines, Z to A", groups => sort(groups).reverse());
    this.groups("Reverse lines", groups => groups.reverse());
    this.groups("Shuffle lines", groups => groups.map(group => [Math.random(), group]).sort((a, b) => a[0] - b[0]).map(([, group]) => group));
    this.lines("Remove duplicate lines", lines => lines.filter((line, ix) => !line.trim() || lines.indexOf(line) === ix));
    this.lines("Remove blank lines", lines => lines.filter(line => line.trim()));
    this.lines("Number lines", lines => lines.map((line, ix) => `${ix + 1}. ${line.replace(/^\s*(?:[-*+]|\d+[.)])\s+/, "")}`));
    this.lines("Join lines", lines => [lines.map(line => line.trim()).filter(Boolean).join(" ")]);
    this.selection("UPPER CASE", text => text.toUpperCase());
    this.selection("lower case", text => text.toLowerCase());
    this.selection("Title Case", text => text.toLowerCase().replace(/[\p{L}\p{N}'’]+/gu, (word, at) =>
      at > 0 && small.has(word) ? word : word[0].toUpperCase() + word.slice(1)));
  }

  // Moves lines together with the ones indented below them, such as a list item with its nested items.
  groups(name, change) {
    const indent = line => /^\s*/.exec(line)[0].length;
    this.lines(name, lines => {
      const groups = [];
      let blank = [];
      for (const line of lines) {
        const last = groups.at(-1);
        if (!line.trim()) {
          blank.push(line);
          continue;
        }
        if (last && indent(line) > indent(last[0])) last.push(...blank, line);
        else groups.push(...blank.map(line => [line]), [line]);
        blank = [];
      }
      return change([...groups, ...blank.map(line => [line])]).flat();
    });
  }

  // Works on whole lines, and never on front matter unless it's selected.
  lines(name, change) {
    this.addCommand({
      name,
      run: editor => {
        let { from, to } = editor.selection;
        if (from === to) {
          from = /^---\n[\s\S]*?\n---(\n|$)/.exec(editor.text)?.[0].length ?? 0;
          to = editor.text.replace(/\n+$/, "").length;
          if (to < from) return;
        } else {
          from = editor.text.lastIndexOf("\n", from - 1) + 1;
          // A selection up to the start of a line leaves that line out.
          if (editor.text[to - 1] === "\n") to--;
          const end = editor.text.indexOf("\n", to);
          to = end < 0 ? editor.text.length : end;
        }
        const text = change(editor.text.slice(from, to).split("\n")).join("\n");
        editor.replaceRange(text, from, to);
        editor.selection = { from, to: from + text.length };
      },
    });
  }

  selection(name, change) {
    this.addCommand({
      name: `Change to ${name}`,
      run: editor => {
        const { from } = editor.selection;
        if (!editor.getSelection()) return this.notice("Select some text first");
        const text = change(editor.getSelection());
        editor.replaceSelection(text);
        editor.selection = { from, to: from + text.length };
      },
    });
  }
}
