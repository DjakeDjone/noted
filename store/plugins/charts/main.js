// ```chart
// bar                 bar (the default), line or pie
// title: Kilometres
// Mon: 5
// Tue: 8.5              or 8,5
// ```
const [WIDTH, HEIGHT, LEFT, BOTTOM] = [640, 260, 48, 28];

const escape = text => String(text).replace(/[&<>"]/g, c => `&#${c.charCodeAt(0)};`);
const label = (x, y, text, { anchor = "middle", color = ui.colors.muted, size = 12 } = {}) =>
  `<text x="${x}" y="${y}" text-anchor="${anchor}" fill="${color}" font-size="${size}" font-family="Inter">${escape(text)}</text>`;
const short = text => ([...text].length > 12 ? `${[...text].slice(0, 11).join("")}…` : text);

// 1, 2 or 5 times a power of ten, for about four lines.
const step = range => {
  const power = 10 ** Math.floor(Math.log10(range / 4));
  return [1, 2, 5, 10].map(n => n * power).find(size => range / size <= 5);
};

function axes(points, kind) {
  const values = points.map(point => point.value);
  let [low, high] = [Math.min(0, ...values), Math.max(0, ...values)];
  if (low === high) high = 1;
  const size = step(high - low);
  [low, high] = [Math.floor(low / size) * size, Math.ceil(high / size) * size];
  const y = value => 12 + (HEIGHT - BOTTOM - 12) * (1 - (value - low) / (high - low));
  const slot = (WIDTH - LEFT) / points.length;
  const x = ix => LEFT + slot * (ix + 0.5);
  let svg = "";
  for (let line = Math.round(low / size); line <= Math.round(high / size); line++) {
    const at = y(line * size);
    svg += `<path d="M${LEFT} ${at}H${WIDTH}" stroke="${ui.colors.outline}"/>`;
    svg += label(LEFT - 8, at + 4, Number((line * size).toPrecision(6)), { anchor: "end" });
  }
  // Every label, or as many as fit.
  const every = Math.ceil(points.length / 12);
  points.forEach((point, ix) => {
    if (ix % every === 0) svg += label(x(ix), HEIGHT - 8, short(point.name));
    if (kind === "bar") {
      const [top, height] = [Math.min(y(point.value), y(0)), Math.abs(y(point.value) - y(0))];
      const width = Math.min(slot * 0.7, 64);
      svg += `<rect x="${x(ix) - width / 2}" y="${top}" width="${width}" height="${height}" rx="${Math.min(4, height / 2)}" fill="${ui.colors.accent}"/>`;
    }
  });
  if (kind === "line") {
    svg += `<path d="M${points.map((point, ix) => `${x(ix)} ${y(point.value)}`).join("L")}" fill="none" stroke="${ui.colors.accent}" stroke-width="2.5" stroke-linejoin="round"/>`;
    if (points.length <= 40) svg += points.map((point, ix) => `<circle cx="${x(ix)}" cy="${y(point.value)}" r="3.5" fill="${ui.colors.accent}"/>`).join("");
  }
  return svg;
}

function pie(points) {
  const total = points.reduce((sum, point) => sum + point.value, 0);
  if (points.some(point => point.value < 0) || total <= 0) throw new Error("A pie needs numbers above 0");
  const [cx, cy, r] = [150, HEIGHT / 2, 110];
  let [angle, svg] = [-Math.PI / 2, ""];
  points.forEach((point, ix) => {
    const part = point.value / total;
    const at = angle => `${cx + r * Math.cos(angle)} ${cy + r * Math.sin(angle)}`;
    const shade = 0.18 ** (ix / Math.max(points.length - 1, 5));
    const look = `fill="${ui.colors.accent}" fill-opacity="${shade.toFixed(3)}" stroke="${ui.colors.background}" stroke-width="2"`;
    // An arc can't end where it starts.
    svg += part > 0.9999
      ? `<circle cx="${cx}" cy="${cy}" r="${r}" ${look}/>`
      : `<path d="M${cx} ${cy}L${at(angle)}A${r} ${r} 0 ${part > 0.5 ? 1 : 0} 1 ${at(angle + part * 2 * Math.PI)}Z" ${look}/>`;
    angle += part * 2 * Math.PI;
    const row = HEIGHT / 2 + (ix - (points.length - 1) / 2) * 22;
    if (points.length <= 11) {
      svg += `<rect x="310" y="${row - 6}" width="12" height="12" rx="3" ${look}/>`;
      svg += label(332, row + 4, `${point.name}  ${point.value} (${Math.round(part * 100)}%)`, { anchor: "start", color: ui.colors.text });
    }
  });
  return svg;
}

export default class extends Plugin {
  onload() {
    this.registerCodeBlock("chart", source => this.draw(source));
    this.addCommand({ name: "Insert a chart", run: editor => editor.replaceSelection("\n```chart\nbar\nMon: 5\nTue: 8\nWed: 3\n```\n") });
  }

  draw(source) {
    let [kind, title] = ["bar", ""];
    const points = [];
    for (const line of source.split("\n").map(line => line.trim()).filter(Boolean)) {
      if (["bar", "line", "pie"].includes(line)) kind = line;
      else if (line.startsWith("title:")) title = line.slice(6).trim();
      else {
        const [, name, number] = /^(.*?)\s*:\s*(-?[\d.,]+)$/.exec(line) ?? [];
        const value = Number(number?.replace(",", "."));
        if (name === undefined || isNaN(value)) throw new Error(`Can't read “${line}”: write it like “Mon: 5”`);
        if (/^-?[1-9]\d{0,2},\d{3}$/.test(number)) throw new Error(`“${number}” could be ${number.replace(",", "")} or ${number.replace(",", ".")}: write it like one of these`);
        points.push({ name, value });
      }
    }
    if (points.length === 0) return ui.text("Add lines like “Mon: 5”", { muted: true });
    if (points.length > 500) throw new Error("A chart can have up to 500 values");
    const drawn = kind === "pie" ? pie(points) : axes(points, kind);
    return ui.column(
      title && ui.text(title, { heading: true }),
      ui.svg(`<svg xmlns="http://www.w3.org/2000/svg" width="${WIDTH}" height="${HEIGHT}">${drawn}</svg>`),
    );
  }
}
