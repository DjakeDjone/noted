"""Build the text corpus: stream each source, filter, de-duplicate, drop eval overlap, split off 1 % as held-out.

    python prepare.py OUT --chars md=220e6 prompts=80e6 fw2-de=170e6 ...   (default: DEFAULT_CHARS, ~1B characters)
    python prepare.py OUT --chars fw2-de=2e6 --synthetic notes.jsonl      (small local test)

Writes OUT/train/<source>.jsonl.gz and OUT/heldout/<source>.jsonl.gz, one {"id", "source", "lang", "text"} per line,
plus OUT/stats.json. Needs HF_TOKEN with The Stack's terms accepted for the "md" source.
"""
import argparse
import gzip
import hashlib
import json
import os
import re
import time

# Characters per source for the main run. Synthetic notes are added on top (prepare passes them through the same
# filters); tokenize_arm.py sets the final mix. German ends up near 40 % (PLAN.md §4.1).
DEFAULT_CHARS = {"md": 230e6, "prompts": 80e6, "fw2-de": 180e6, "wiki-de": 70e6, "fwedu-en": 110e6, "cosmo-en": 60e6}

STOP = {
    "en": set("the and of to is in that for it with you this are on be not or as can".split()),
    "de": set("der die und das ist nicht ich mit sie den ein zu auf für es sich eine auch wir oder kann".split()),
}
SKIP_PATH = re.compile(r"(?i)(^|/)(changelog|changes|history|license|licence|copying|notice|code_of_conduct|"
                       r"contributors|authors|third.party|security)[^/]*$|(^|/)(node_modules|vendor)/")
SECRET = re.compile(r"(?i)\b([\w-]*(?:key|token|secret|passw(?:or)?d)[\w-]*\s*[:=]\s*[\"']?)[A-Za-z0-9+/=_-]{16,}(?=[\s\"']|$)", re.M)
TAG = re.compile(r"<[^>\n]{1,300}>")
IMAGE = re.compile(r"!\[[^\]]*\]\([^)]*\)")


def guess_lang(text, min_hits=5):
    """'en', 'de' or None (neither: too few function words, e.g. another language or mostly code)."""
    letters = [c for c in text[:5000] if c.isalpha()]
    if sum(c > "\u024f" for c in letters) > 0.05 * len(letters):  # mostly non-Latin script around English code
        return None
    words = re.findall(r"[a-zäöüß]+", text[:5000].lower())
    hits = {lang: sum(w in stop for w in words) for lang, stop in STOP.items()}
    lang = max(hits, key=hits.get)
    return lang if hits[lang] >= max(min_hits, 0.04 * len(words) if min_hits > 1 else 0) else None


def keep(text, source, path=""):
    if not 200 <= len(text) <= 100_000:
        return False
    longest = max(map(len, text.split("\n")))
    if longest > (1000 if source == "md" else 5000):  # minified or generated (in prose, paragraphs are lines)
        return False
    if source != "notes" and sum(c.isalpha() for c in text) < 0.5 * len(text):  # tables of numbers, code dumps, ASCII art
        return False
    if source == "md":
        if SKIP_PATH.search(path):
            return False
        if sum(map(len, TAG.findall(text))) > 0.2 * len(text):  # HTML pages saved as .md
            return False
        if len(IMAGE.findall(text)) * 250 > len(text):  # badge walls and screenshot galleries
            return False
    return True


def stream(source, token):
    """(text, lang, path) per document. Language comes from the dataset where it has one."""
    def ds(path, **kw):
        from datasets import load_dataset
        return load_dataset(path, split="train", streaming=True, token=token, **kw)

    if source == "md":
        for r in ds("bigcode/the-stack-dedup", data_dir="data/markdown"):
            yield r["content"], guess_lang(r["content"]), r["max_stars_repo_path"]
    elif source == "prompts":  # real prompts people typed (first user turn), ODC-BY
        names = {"English": "en", "German": "de"}
        for r in ds("allenai/WildChat-4.8M"):
            if r["language"] in names and not r["toxic"] and r["conversation"]:
                yield r["conversation"][0]["content"], names[r["language"]], ""
    elif source == "fw2-de":
        for r in ds("HuggingFaceFW/fineweb-2", name="deu_Latn"):
            yield r["text"], "de", ""
    elif source == "wiki-de":
        for r in ds("wikimedia/wikipedia", name="20231101.de"):
            yield f"# {r['title']}\n\n{r['text']}", "de", ""
    elif source == "fwedu-en":
        for r in ds("HuggingFaceTB/smollm-corpus", name="fineweb-edu-dedup"):
            yield r["text"], "en", ""
    elif source == "cosmo-en":
        for r in ds("HuggingFaceTB/smollm-corpus", name="cosmopedia-v2"):
            yield r["text"], "en", ""
    elif os.path.isdir(source):  # your own notes: every .md file, skipping dependency and build folders
        for root, dirs, files in os.walk(source):
            dirs[:] = [d for d in dirs if not d.startswith(".") and d not in ("node_modules", "dist", "build")]
            for name in sorted(files):
                if name.endswith(".md"):
                    with open(os.path.join(root, name), errors="replace") as f:
                        text = f.read()
                    yield text, guess_lang(text, min_hits=1), os.path.relpath(os.path.join(root, name), source)
    elif os.path.exists(source):  # local JSONL from synth.py
        with open(source) as f:
            for line in f:
                r = json.loads(line)
                yield r["text"], r["lang"], ""
    else:
        raise SystemExit(f"unknown source {source}")


def norm(text):
    return " ".join(text.lower().split())


def shingles(text, n=10):
    words = norm(text).split()
    return {hash(" ".join(words[i:i + n])) for i in range(max(1, len(words) - n + 1))}


def eval_shingles():
    """10-word spans of every hand-written eval case (eval/cases.jsonl)."""
    spans = set()
    path = os.path.join(os.path.dirname(__file__), "..", "eval", "cases.jsonl")
    with open(path) as f:
        for line in f:
            c = json.loads(line)
            spans |= shingles(c["prefix"] + (c.get("expected") or "") + c["suffix"])
    return spans


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--chars", nargs="*", default=[f"{k}={v:.0f}" for k, v in DEFAULT_CHARS.items()],
                    help="source=characters (kept, before the held-out split)")
    ap.add_argument("--notes", nargs="*", default=[], help="folders of your own .md notes, used whole")
    ap.add_argument("--notes-heldout-percent", type=int, default=20)
    ap.add_argument("--synthetic", nargs="*", default=[], help="JSONL files from synth.py, used whole")
    ap.add_argument("--heldout-percent", type=int, default=1)
    args = ap.parse_args()

    token = os.environ.get("HF_TOKEN")
    budgets = {k: float(v) for k, v in (a.split("=") for a in args.chars)}
    budgets |= {path: float("inf") for path in args.synthetic + args.notes}
    contaminated, seen, stats = eval_shingles(), set(), {}
    for split in ("train", "heldout"):
        os.makedirs(os.path.join(args.out, split), exist_ok=True)

    for source, budget in budgets.items():
        name = "notes" if os.path.isdir(source) else os.path.basename(source).split(".")[0]
        heldout_percent = args.notes_heldout_percent if name == "notes" else args.heldout_percent
        files = {s: gzip.open(os.path.join(args.out, s, f"{name}.jsonl.gz"), "wt") for s in ("train", "heldout")}
        st = stats.setdefault(name, {"read": 0, "kept": 0, "chars": 0, "dropped": {}, "lang": {}})
        start = time.time()
        docs = stream(source, token)
        for text, lang, path in docs:
            st["read"] += 1
            text = SECRET.sub(r"\1<redacted>", text.replace("\r\n", "\n").strip()) + "\n"
            digest = hashlib.sha1(norm(text).encode()).hexdigest()[:16]
            reason = ("filter" if not keep(text, name, path) else "language" if not lang else
                      "duplicate" if digest in seen else "eval overlap" if shingles(text) & contaminated else None)
            if reason:
                st["dropped"][reason] = st["dropped"].get(reason, 0) + 1
                continue
            seen.add(digest)
            split = "heldout" if int(digest, 16) % 100 < heldout_percent else "train"
            files[split].write(json.dumps({"id": digest, "source": name, "lang": lang, "text": text},
                                          ensure_ascii=False) + "\n")
            st["kept"] += 1
            st["chars"] += len(text)
            st["lang"][lang] = st["lang"].get(lang, 0) + len(text)
            if st["kept"] % 10_000 == 0:
                print(f"{name}: {st['chars'] / 1e6:.0f}M chars, {st['kept']}/{st['read']} docs, "
                      f"{time.time() - start:.0f}s", flush=True)
            if st["chars"] >= budget:
                break
        docs.close()  # a suspended streaming generator keeps download threads alive at exit
        for f in files.values():
            f.close()
        print(name, json.dumps(st), flush=True)
    with open(os.path.join(args.out, "stats.json"), "w") as f:
        json.dump(stats, f, indent=1)


if __name__ == "__main__":
    main()
