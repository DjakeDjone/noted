"""Source of cases.jsonl: edit the cases here, then `python make_cases.py cases.jsonl`.

The cursor is █; `expected` is the ideal insertion, `accept` other good ones, `regex` a format check for open-ended
spots (it checks the form, not the meaning: an LLM judge covers that). expected "" means: suggest nothing.
Ids starting with "de-" are German; keep them at about a quarter of the set."""
import json, sys

C = []
def case(id, cat, text, expected=None, accept=(), regex=None, note=None):
    prefix, suffix = text.split("█")
    c = {"id": id, "category": cat, "lang": "de" if id.startswith("de-") else "en", "prefix": prefix, "suffix": suffix}
    if expected is not None: c["expected"] = expected
    if accept: c["accept"] = list(accept)
    if regex: c["regex"] = regex
    if note: c["note"] = note
    C.append(c)

# --- prose where the context decides the answer
case("prose-trip", "prose", "# Trip to Lisbon\n\nWe land on Friday at 9:40 and the check-in is at 15:00, so we have a few hours to kill. Maria suggested leaving the bags at the station lockers.\n\nOn Saturday we want to visit Belém in the morning. Maria wants to try the pastéis de █",
     "nata.", ["nata", "Belém.", "Belém", "nata there.", "Belém there."])
case("prose-meeting", "prose", "# Team sync, 12 March\n\nAttendees: Jonas, Priya, Tom\n\n- Priya will send the updated budget by Thursday.\n- Tom takes over the onboarding docs.\n\nNext meeting: Friday, after Priya has sent the █",
     "updated budget.", ["updated budget", "budget.", "budget"])
case("prose-deadline", "prose", "The deadline moved from March 3 to █, which gives us exactly two more weeks.",
     "March 17", regex=r"^March 17(th)?$", note="infill: needs date arithmetic from the suffix")
case("prose-db", "prose", "We compared three databases: PostgreSQL, SQLite and DuckDB. For the prototype we picked SQLite because it needs no server. For analytics, though, Duck█",
     "DB is much faster.", regex=r"^DB\b", note="mid-word cursor")
case("prose-decays", "prose", "The forgetting curve shows how quickly memory dec█",
     "ays over time.", regex=r"^(ays|lines)\b", note="mid-word cursor")
case("prose-passport", "prose", "## Before the trip\n\nI need to renew my passp█",
     "ort.", regex=r"^ort\b", note="mid-word cursor")
case("prose-cat", "prose", "Our cat Miso hates the vacuum cleaner. Whenever I start it, Miso hides under the █",
     "bed.", regex=r"^(bed|sofa|couch|table|desk|stairs|blanket)\b")
case("prose-helix", "prose", "I switched from Vim to Helix last month. Most things feel better, but the thing I miss most from █",
     "Vim is the plugin ecosystem.", regex=r"^Vim\b")
case("prose-recipe", "prose", "## Ingredients\n\n- 200 g flour\n- 2 eggs\n- 300 ml milk\n- a pinch of salt\n\n## Steps\n\n1. Whisk the flour and the █",
     "eggs.", regex=r"^(eggs|salt|milk)\b")
case("prose-readme", "prose", "# noted\n\nA small, fast markdown editor.\n\n## Install\n\n```sh\ncargo install --path .\n```\n\n## Usage\n\nOpen a note with `noted █",
     "path/to/note.md`.", regex=r"^\S+\.md`")
case("prose-repeat-name", "prose", "Dr. Okonkwo explained the results of the blood test. Everything is fine, but Dr. Okon█",
     "kwo wants to repeat it in six months.", regex=r"^kwo\b", note="copying a rare name from context")

# --- knowledge (hard for a 90M model; tracked separately)
case("know-ebbinghaus", "knowledge", "## Spaced repetition\n\nReviews are scheduled at increasing intervals. The idea goes back to the forgetting curve, first described by Hermann █",
     "Ebbinghaus.", ["Ebbinghaus", "Ebbinghaus in 1885."])
case("know-atwood", "knowledge", "> The best code is no code at all.\n> — Jeff █", "Atwood", ["Atwood."])
case("de-know-kafka", "knowledge", "Ich habe heute angefangen, „Der Prozess“ von Franz █", "Kafka zu lesen.", regex=r"^Kafka\b")

# --- lists
case("list-weekdays", "list", "## Weekly plan\n\n- Monday: gym\n- Tuesday: piano\n- Wednesday: gym\n- Thursday: piano\n- █",
     "Friday: gym", ["Friday: gym "], regex=r"^Friday: gym$")
case("list-months", "list", "## 2026 reviews\n\n- [x] January\n- [x] February\n- [x] March\n- [ ] █", "April")
case("list-numbered", "list", "## Build from source\n\n1. Install Rust\n2. Clone the repo\n3. Run `cargo build --release`\n4. █",
     "Run `./target/release/noted`", regex=r"^(Run|Start|Open|Launch|Copy|Install) ")
case("list-nested", "list", "- Fruits\n  - apple\n  - pear\n- Vegetables\n  - carrot\n  - █",
     "potato", regex=r"^(potato|onion|leek|broccoli|cucumber|tomato|pepper|spinach|lettuce|zucchini|cabbage|peas|beans|celery|garlic|kale|cauliflower)$")
case("task-promised", "task", "Promised in the call:\n> I'll send the slides and book the room.\n\n## Todo\n\n- [ ] Send the slides\n- [ ] █",
     "Book the room", ["Book the room.", "book the room"])
case("task-shopping", "task", "Party on Saturday, 12 people.\n\n- [x] Invitations\n- [ ] Drinks\n- [ ] █",
     "Food", regex=r"^[A-Z][a-z]+( [a-z]+)*$")

# --- tables
case("table-separator", "table", "| Name | Role | Start |\n█", "|------|------|-------|",
     regex=r"^\|( *:?-{3,}:? *\|){3}$")
case("table-row", "table", "| Day | Distance | Time |\n|-----|----------|------|\n| Mon | 5 km | 28 min |\n| Wed | 7 km | 41 min |\n| █",
     "Fri | 6 km | 34 min |", regex=r"^(Thu|Fri|Sat|Sun) \| \d+([.,]\d)? km \| \d+ min \|$")
case("table-cell", "table", "| Fruit | Price |\n|---|---|\n| Apple | 0.50 € |\n| Pear | █ |\n| Plum | 0.30 € |",
     "0.60 €", regex=r"^\d+[.,]\d{2} €$", note="infill inside a cell")
case("table-header", "table", "## Books 2026\n\n| █", "Title | Author | Rating |", regex=r"^\w[\w ]* \|( \w[\w ]* \|)+$")

# --- headings and sequences
case("heading-week", "heading", "## Week 1\n\nRead chapters 1–3.\n\n## Week 2\n\nRead chapters 4–6.\n\n## Week █", "3")
case("heading-chapters", "heading", "## Week 1\n\nRead chapters 1–3.\n\n## Week 2\n\nRead chapters 4–6.\n\n## Week 3\n\nRead chapters █",
     "7–9.", ["7–9", "7-9.", "7-9"])
case("date-journal", "heading", "# Journal\n\n## 2026-03-02\n\nSlept badly.\n\n## 2026-03-03\n\nBetter day.\n\n## 2026-03-0█", "4")
case("date-sprint", "prose", "Sprint 14 runs from Monday, 9 March to Friday, 20 █", "March.", ["March", "March 2026."])

# --- code
case("code-close-fence", "code", "To list the files:\n\n```sh\nls -la\n█", "```")
case("code-python", "code", "```python\nimport json\n\nwith open(\"data.json\") as f:\n    data = █\n```", "json.load(f)")
case("code-rust-string", "code", "```rust\nfn main() {\n    println!(\"█\");\n}\n```", "Hello, world!",
     regex=r"^[^\"\n]+$", note="infill inside a string: must not repeat the closing quote")
case("code-inline", "code", "Build with `cargo build --release`, then start it with `cargo █` from the repo.",
     "run --release", ["run"])
case("code-lang", "code", "My `.bashrc` alias:\n\n```█", "sh", ["bash", "shell", "zsh"])

# --- links and markdown syntax
case("link-wiki", "link", "See [[Project Atlas]] for the roadmap.\n\n## Budget\n\nThe numbers for this quarter are in [[Project █", "Atlas]]", ["Atlas]].", "Atlas]] too."])
case("link-url", "link", "I use [Zola](https://www.getzola.org) for my blog.\n\nIf you want to try it, start with [Zola](█",
     "https://www.getzola.org)", regex=r"^https://www\.getzola\.org/?[\w/-]*\)")
case("link-image", "link", "![Screenshot of the menu|400](screenshot-menu.png)\n\n![Screenshot of the settings|400](screenshot-█",
     "settings.png)", regex=r"^[\w-]+\.png\)$")
case("syntax-bold", "syntax", "Remember to **back up your laptop█ before the update.", "**")
case("syntax-code", "syntax", "Pass the `--release█ flag for a fast build.", "`")
case("math-inline", "syntax", "The area of a circle is $A = \\pi r█", "^2$", ["^2$.", "^{2}$", "^{2}$."])
case("math-block", "syntax", "$$\n\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}\n█", "$$")

# --- frontmatter
case("front-tags", "frontmatter", "---\ntitle: Reading list\ntags: [books, █", "reading]", regex=r"^[\w-]+(, [\w-]+)*\]$")
case("front-key", "frontmatter", "---\ntitle: Trip to Lisbon\ndate: 2026-05-14\n█\n---\n\n# Trip to Lisbon",
     "tags: [travel, portugal]", regex=r"^(tags|author|location|aliases|draft|updated|place|category):")

# --- say nothing: the text at the cursor is already complete
case("silent-midline", "silent", "The meeting starts at █10:00 tomorrow.", "")
case("silent-task", "silent", "- [x] Pay rent\n- [ ] Call █mom\n- [ ] Water the plants", "")
case("silent-row", "silent", "| Fruit | Price |\n|---|---|\n| Apple | 0.50 € |█\n| Pear | 0.80 € |", "")
case("silent-fence", "silent", "```sh\ncargo run --release█\n```", "")
case("silent-signoff", "silent", "Thanks again for your help with the move!█\n\nBest,\nSam", "")
case("silent-heading", "silent", "## Ingredients█\n\n- 200 g flour", "")

# --- German notes
case("de-uhrzeit", "list", "# Termine\n\n- Montag: Zahnarzt um 9 Uhr\n- Mittwoch: Elternabend um █", "19 Uhr", regex=r"^\d{1,2}([:.]\d{2})? Uhr$")
case("de-verschoben", "prose", "Die Besprechung wurde von Dienstag auf █ verschoben, weil Jonas krank ist.", "Donnerstag",
     regex=r"^(Montag|Mittwoch|Donnerstag|Freitag|nächste Woche|nächsten \w+)$")
case("de-einkauf", "task", "## Einkaufsliste\n\n- [ ] Milch\n- [ ] Eier\n- [ ] █", "Brot", regex=r"^(Brot|Butter|Käse|Mehl|Zucker|Äpfel|Obst|Gemüse|Joghurt|Nudeln|Reis|Kaffee|Tee|Wasser|Saft|Salz|Tomaten|Kartoffeln|Bananen|Wurst|Quark|Sahne|Honig|Marmelade|Zwiebeln|Öl)$")
case("de-wort", "prose", "Morgen muss ich unbedingt die Steuererkl█", "ärung abgeben.", regex=r"^ärung\b", note="mid-word cursor")

case("de-wochenplan", "list", "## Wochenplan\n\n- Montag: Sport\n- Dienstag: Klavier\n- Mittwoch: Sport\n- Donnerstag: Klavier\n- █",
     "Freitag: Sport", regex=r"^Freitag: Sport$")
case("de-laufen", "table", "| Tag | Strecke | Zeit |\n|---|---|---|\n| Mo | 5 km | 28 min |\n| Mi | 7 km | 41 min |\n| █",
     "Fr | 6 km | 34 min |", regex=r"^(Do|Fr|Sa|So) \| \d+([.,]\d)? km \| \d+ min \|$")
case("de-versprochen", "task", "Im Telefonat versprochen:\n> Ich schicke die Folien und buche den Raum.\n\n## Aufgaben\n\n- [ ] Folien schicken\n- [ ] █",
     "Raum buchen", ["Raum buchen.", "Den Raum buchen", "den Raum buchen"])
case("de-teamtreffen", "prose", "# Teamtreffen, 12. März\n\nTeilnehmer: Jonas, Priya, Tom\n\n- Priya schickt das aktualisierte Budget bis Donnerstag.\n- Tom übernimmt die Onboarding-Doku.\n\nNächstes Treffen: Freitag, nachdem Priya das aktualisierte █",
     "Budget geschickt hat.", regex=r"^Budget (geschickt|verschickt) hat\.?$")
case("de-kapitel", "heading", "## Woche 1\n\nKapitel 1–3 lesen.\n\n## Woche 2\n\nKapitel 4–6 lesen.\n\n## Woche 3\n\nKapitel █",
     "7–9 lesen.", ["7–9 lesen", "7-9 lesen.", "7-9 lesen"])
case("de-rezept", "prose", "## Zutaten\n\n- 200 g Mehl\n- 2 Eier\n- 300 ml Milch\n- eine Prise Salz\n\n## Zubereitung\n\n1. Mehl und █",
     "Eier verrühren.", regex=r"^(Eier|Milch|Salz)\b")
case("de-vorbereiten", "prose", "Ich muss noch die Wohnungsübergabe vorber█", "eiten.", regex=r"^eiten\b", note="mid-word cursor")
case("de-wikilink", "link", "Siehe [[Projekt Atlas]] für die Roadmap.\n\n## Budget\n\nDie Zahlen für dieses Quartal stehen in [[Projekt █",
     "Atlas]]", ["Atlas]].", "Atlas]] ."])
case("de-fett", "syntax", "Vor dem Update unbedingt **den Laptop sichern█ und danach neu starten.", "**")
case("de-still-uhrzeit", "silent", "Das Treffen beginnt morgen um █10 Uhr im großen Raum.", "")
case("de-still-gruss", "silent", "Vielen Dank nochmal für die Hilfe beim Umzug!█\n\nViele Grüße\nSam", "")

# --- the answer is only in the text below the cursor: tests whether fill-in-the-middle earns its cost
case("below-summary", "below", "# Trip to Portugal\n\nCities: █\n\n## Day 1–3: Lisbon\n\nTram 28, Belém, Alfama.\n\n## Day 4–5: Porto\n\nRibeira, port cellars.",
     "Lisbon and Porto", regex=r"^Lisbon(,| and) Porto\.?$")
case("below-no-duplicate", "below", "## Todo\n\n- [ ] █\n- [ ] Buy milk\n- [ ] Call Anna",
     regex=r"^(?!Buy milk|Call Anna)[A-Z][a-z]+( \S+)*$", note="anything but the items already below")
case("below-footnote", "below", "Spaced repetition beats cramming for long-term retention[^█\n\n[^cepeda]: Cepeda et al., 2006, Psychological Bulletin.",
     "cepeda]", ["cepeda].", "cepeda]."])
case("below-step", "below", "## Setup\n\n1. Install Rust\n2. █\n3. Run `cargo build --release` inside the cloned folder",
     "Clone the repo", regex=r"^Clone\b")
case("de-unten-orte", "below", "# Urlaub in Österreich\n\nOrte: █\n\n## Tag 1–3: Wien\n\nPrater, Naschmarkt.\n\n## Tag 4–5: Salzburg\n\nAltstadt, Festung.",
     "Wien und Salzburg", regex=r"^Wien(,| und) Salzburg\.?$")
case("de-unten-doppelt", "below", "## Einkaufsliste\n\n- [ ] █\n- [ ] Milch\n- [ ] Brot",
     regex=r"^(Butter|Käse|Mehl|Zucker|Äpfel|Obst|Gemüse|Joghurt|Nudeln|Reis|Kaffee|Tee|Wasser|Saft|Salz|Tomaten|Kartoffeln|Bananen|Eier|Quark|Sahne|Honig|Zwiebeln|Öl)$",
     note="anything but the items already below")

ids = [c["id"] for c in C]
assert len(ids) == len(set(ids))
with open(sys.argv[1], "w", encoding="utf-8") as f:
    for c in C:
        f.write(json.dumps(c, ensure_ascii=False) + "\n")
print(len(C), "cases,", sum(c["lang"] == "de" for c in C), "German")
