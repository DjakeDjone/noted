const URL = /(?<![(<\]"'\w])https?:\/\/[^\s<>"'`]+/g;
const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " ", ndash: "–", mdash: "—", hellip: "…", rsquo: "’", lsquo: "‘", rdquo: "”", ldquo: "“", auml: "ä", ouml: "ö", uuml: "ü", Auml: "Ä", Ouml: "Ö", Uuml: "Ü", szlig: "ß" };
const decode = text => text.replace(/&(#x?[\da-f]+|\w+);/gi, (all, name) => {
  if (name[0] !== "#") return ENTITIES[name] ?? all;
  const code = name[1].toLowerCase() === "x" ? parseInt(name.slice(2), 16) : Number(name.slice(1));
  return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : all;
});

export default class extends Plugin {
  onload() {
    this.addCommand({ name: "Add titles to the selected links, or to all", run: editor => this.run(editor) });
  }

  title(url) {
    const page = this.fetch(url, { headers: { "User-Agent": "Mozilla/5.0 (compatible; Noted)", Accept: "text/html" } });
    const title = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(page.ok ? page.text : "")?.[1] ?? "";
    // Brackets would end the link early.
    return decode(title).replace(/[[\]]/g, "").replace(/\s+/g, " ").trim();
  }

  run(editor) {
    const { from, to } = editor.selection.from < editor.selection.to ? editor.selection : { from: 0, to: editor.text.length };
    let [found, failed] = [0, 0];
    const titled = match => {
      // A sentence's punctuation isn't part of the address, nor is a bracket opened before it.
      let url = match.replace(/[.,;:!?*_~]+$/, "");
      if (url.endsWith(")") && !url.includes("(")) url = url.slice(0, -1);
      if (found + failed >= 20) return match;
      let title = "";
      try {
        title = this.title(url);
      } catch (error) {
        console.log(error.message);
      }
      if (!title) {
        failed++;
        return match;
      }
      found++;
      return `[${title}](${url.replace(/\(/g, "%28").replace(/\)/g, "%29")})${match.slice(url.length)}`;
    };
    // Every second part is code, which stays as it is.
    const parts = editor.text.slice(from, to).split(/(```[\s\S]*?```|`[^`\n]*`)/);
    const text = parts.map((part, ix) => (ix % 2 ? part : part.replace(URL, titled))).join("");
    if (found > 0) editor.replaceRange(text, from, to);
    this.notice(found + failed === 0 ? "No bare links here" : `${found} links titled${failed ? `, ${failed} pages had no title` : ""}`);
  }
}
