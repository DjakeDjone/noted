"""Cursor positions shared by training (tokenize_arm.py) and evaluation (make_heldout.py).

Both objectives call example() with the same per-cut seed, so they cut at identical cursors (PLAN.md §4.3).
"""
import random
import re

MARKER = re.compile(r"^\s*(?:[-*+] \[[ xX]\] |[-*+] |\d+[.)] |#{1,6} |> |\| )?")
PREFIX_CHARS, SUFFIX_CHARS = 2000, 300


def lines(doc):
    return [m for m in re.finditer(r"[^\n]*", doc) if m.group().strip()]


def cut(doc, rng):
    """A cursor position and the end of the text to insert there, shaped like what the editor sees."""
    line = rng.choice(lines(doc))
    start, end, text = line.start(), line.end(), line.group()
    kind = rng.random()
    if kind < 0.50:  # rest of the line, from anywhere in it (mid-word too)
        return start + rng.randrange(len(text)), end
    if kind < 0.70:  # rest of the line, from just after its list/heading/table marker
        return start + MARKER.match(text).end(), end
    if kind < 0.90:  # a few words inside the line: inline code, cells, closing ** and the like
        words = [m.start() for m in re.finditer(r"\S+", text)]
        i = rng.randrange(len(words))
        j = min(len(words), i + rng.randint(1, 6))
        return start + words[i], start + (words[j] if j < len(words) else len(text))
    at = start + rng.randrange(len(text) + 1)  # nothing is missing: learn to stay silent
    return at, at


def window(doc, at, chars=PREFIX_CHARS):
    """The text before the cursor the app sends: at most `chars`, starting at a line start when cut."""
    prefix = doc[max(0, at - chars):at]
    if at > chars and "\n" in prefix:
        prefix = prefix[prefix.index("\n") + 1:]
    return prefix


def example(doc, rng, fim):
    """(prefix, suffix, target) as text. Prefix-only: suffix is None and the target is the rest of the line plus
    its newline. FIM: the target is the missing span; the caller adds the FIM and end tokens."""
    at, middle_end = cut(doc, rng)
    prefix = window(doc, at)
    if not fim:
        return prefix, None, doc[at:].split("\n", 1)[0] + "\n"
    return prefix, doc[middle_end:middle_end + rng.randint(0, SUFFIX_CHARS)], doc[at:middle_end]


def heldout_case(doc, rng):
    """One eval case shaped like the app's trigger, in run_eval.py's format (without id/category/lang).

    line (75 %): cursor inside a line, expected = the rest of it (at most 80 characters, so 32 tokens can finish it);
      half are at the end of the note (no suffix), half have the following lines as suffix.
    silent (10 %): cursor at the end of a line that closes a block, expected "".
    mid (15 %): a few words missing inside a line, the rest of the line and below as suffix.
    """
    kind = rng.random()
    candidates = lines(doc)
    if kind < 0.10:
        ends = [m for m in candidates if doc[m.end():m.end() + 2] in ("\n\n", "\n", "")]
        if ends:
            m = rng.choice(ends)
            return {"kind": "silent", "prefix": window(doc, m.end()), "suffix": doc[m.end():m.end() + SUFFIX_CHARS],
                    "expected": ""}
    line = rng.choice(candidates)
    start, end, text = line.start(), line.end(), line.group()
    if kind < 0.25:
        words = [m.start() for m in re.finditer(r"\S+", text)]
        if len(words) >= 3:
            i = rng.randrange(1, len(words) - 1)
            j = min(len(words) - 1, i + rng.randint(1, 3))
            at, middle_end = start + words[i], start + words[j]
            return {"kind": "mid", "prefix": window(doc, at), "suffix": doc[middle_end:middle_end + SUFFIX_CHARS],
                    "expected": doc[at:middle_end]}
    low = max(start + MARKER.match(text).end(), end - 80)
    if low >= end:
        return None
    at = rng.randrange(low, end)
    suffix = "" if rng.random() < 0.5 else doc[end:end + SUFFIX_CHARS]
    return {"kind": "line", "prefix": window(doc, at), "suffix": suffix, "expected": doc[at:end]}


if __name__ == "__main__":  # self-test
    doc = "# Plan\n\n- [ ] call **Anna** about `cargo build`\n- buy milk\n\nWe meet on Friday at the station.\n"
    for seed in range(500):
        p, s, t = example(doc, random.Random(seed), fim=False)
        fp, fs, ft = example(doc, random.Random(seed), fim=True)
        assert p == fp, "both objectives must cut at the same cursor"
        assert p in doc and t.endswith("\n") and "\n" not in t[:-1]
        assert (fp + ft + fs) in doc
        c = heldout_case(doc, random.Random(seed))
        if c:
            assert c["prefix"] + c["expected"] + c["suffix"] in doc and "\n" not in c["expected"]
    long = "\n".join(f"line {i} " + "x" * 50 for i in range(200))
    assert window(long, len(long)).startswith("line ") and len(window(long, len(long))) <= PREFIX_CHARS
    print("ok")
