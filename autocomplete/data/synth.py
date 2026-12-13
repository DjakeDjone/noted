"""Synthetic notes from the coding-agent CLIs on subscriptions (no API keys). PLAN.md §4.2.

    python synth.py preview --n 5                          # print one call's prompt
    python synth.py run OUT --n 60000                      # resumable; appends to OUT/raw.jsonl
    python synth.py run OUT --n 60000 --backends claude agy
    python synth.py collect OUT                            # filters into OUT/synthetic.jsonl for prepare.py

All backends pull from one queue of note specs, each call writes --per-call notes to spread the CLIs' fixed
overhead (Codex spends ~20k input tokens on its own instructions). A backend stops after 5 failures in a row (its
limit is reached); Codex also stops once its weekly limit reaches --codex-percent.
Half the notes are what programmers write in a Markdown editor: prompts, agent instructions, READMEs, issues.
"""
import argparse
import glob
import json
import os
import queue
import random
import re
import subprocess
import tempfile
import threading
import time

from prepare import guess_lang

BACKENDS = {  # argv before the prompt, parallel calls
    "claude": (["claude", "-p", "--model", "claude-haiku-5-5", "--tools", "", "--no-session-persistence",
                "--strict-mcp-config", "--setting-sources", "local"], 8),
    "agy": (["agy", "--model", "Gemini 4 Hydrogen (Low)", "-p"], 4),
    "codex": (["codex", "exec", "-m", "gpt-6-luna", "-c", 'model_reasoning_effort="low"', "--skip-git-repo-check",
               "--sandbox", "read-only", "-o", "{out}"], 16),
    "opencode": (["opencode", "run", "-m", "opencode/deepseek-v4.1-flash-free"], 4),
}
SEP = re.compile(r"^=+ ?NOTE (\d+) ?=+\s*$", re.M)

DEV_GENRES = [
    "prompt for an AI coding assistant describing a feature to build", "system prompt for an LLM-powered app",
    "AGENTS.md / CLAUDE.md instructions for a code repository", "README for a small open-source project",
    "GitHub issue reporting a bug, with steps to reproduce", "pull request description", "design doc / RFC",
    "architecture decision record", "API reference for one endpoint", "debugging notes while chasing a bug",
    "code review notes", "release checklist", "incident postmortem", "cheat sheet of shell commands",
    "notes comparing prompt variants and their outputs", "stand-up notes", "onboarding guide for a new developer",
    "TODO list for a side project", "learning notes on a programming language feature", "benchmark results write-up",
]
GENRES = [
    "meeting notes", "journal entry", "to-do list", "recipe", "study notes", "project plan", "trip plan",
    "book notes", "workout log", "budget table", "brainstorm", "email draft", "shopping list", "interview notes",
    "decision log", "reading list", "research notes", "how-to", "lecture notes", "event planning notes",
]
DEV_DOMAINS = [
    "a Rust CLI tool", "a React web app", "a Python data pipeline", "Kubernetes deployments", "a mobile app",
    "a PostgreSQL schema migration", "an LLM chatbot", "a game in Godot", "CI/CD with GitHub Actions",
    "a home-lab server", "a machine-learning training run", "a browser extension", "an embedded C project",
    "a REST API in Go", "a static site generator", "a Discord bot", "a VS Code extension", "an iOS app in Swift",
    "Terraform infrastructure", "a text editor plugin",
]
DOMAINS = [
    "work at a small company", "university courses", "cooking", "travel", "personal finance", "fitness",
    "gardening", "home renovation", "parenting", "music practice", "photography", "a book club", "volunteering",
    "health appointments", "moving to a new city", "language learning", "a wedding", "a research project",
    "freelancing", "board games",
]
FEATURES = [
    "headings", "nested lists", "a task list with [ ] and [x]", "a table", "a fenced code block", "`inline code`",
    "[[wikilinks]] to other notes", "a Markdown link", "an image ![alt](path.png)", "a footnote", "YAML front matter",
    "a quote", "bold and italic", "numbered steps", "a callout like > [!NOTE]", "$inline math$", "dates and times",
]
STYLES = ["clean and well organized", "terse fragments, like quick notes", "a few typos and abbreviations, the way "
          "people really type"]
WORDS = [60, 120, 250, 450, 800]


def spec(rng):
    dev = rng.random() < 0.5
    lang = rng.choice(["English", "German"])
    genre = rng.choice(DEV_GENRES if dev else GENRES)
    domain = rng.choice(DEV_DOMAINS if dev else DOMAINS if rng.random() < 0.8 else DEV_DOMAINS)
    features = ", ".join(rng.sample(FEATURES, rng.randint(2, 4)))
    german = " Keep technical terms in English where German developers would." if lang == "German" and dev else ""
    text = (f"{genre}, in {lang}.{german} Topic area (adapt it so it fits): {domain}. About {rng.choice(WORDS)} words. "
            f"Use where it fits: {features}. Style: {rng.choice(STYLES)}.")
    return text, {"lang": "de" if lang == "German" else "en", "genre": genre, "dev": dev}


def call_prompt(specs):
    lines = "\n".join(f"Note {k}: {text}" for k, (text, _) in enumerate(specs, 1))
    return (f"Write {len(specs)} separate notes, each as someone would type it into a Markdown notes app for "
            "themselves. Invent specific names, numbers and details.\n"
            f"Start each note with a line that is exactly ===== NOTE k ===== (k = 1 to {len(specs)}). Output nothing "
            "else: no preamble, no closing remark, no code fence around a note. Do not use any tools.\n\n" + lines)


def group(g, per_call, seed=0):
    return [spec(random.Random(f"{seed}:{g * per_call + k}")) for k in range(per_call)]


def split_notes(out, n):
    parts = SEP.split(out)  # ["", "1", text1, "2", text2, ...]
    return {int(k): t.strip() for k, t in zip(parts[1::2], parts[2::2]) if 1 <= int(k) <= n and t.strip()}


def codex_percent():
    """Weekly used_percent from the newest Codex session log (it is not in `codex exec` output)."""
    files = glob.glob(os.path.expanduser("~/.codex/sessions/*/*/*/*.jsonl"))
    if not files:
        return None
    for path in sorted(files, key=os.path.getmtime, reverse=True)[:20]:  # the newest may be a call still running
        with open(path) as f:
            hits = re.findall(r'"primary":\{"used_percent":([\d.]+)', f.read())
        if hits:
            return float(hits[-1])
    return None


def clean(text):
    """The note, or None when it reads like a chat reply instead of a note."""
    text = text.strip()
    fence = re.fullmatch(r"```(?:markdown|md)?\n(.*)\n```", text, re.S)
    text = (fence.group(1) if fence else text).strip()
    if re.match(r"(?i)(here is|here's|sure|certainly|hier ist|gerne)\b", text) or re.search(r"(?i)as an ai\b", text):
        return None
    return text + "\n" if len(text) >= 200 else None



def run(args):
    os.makedirs(args.out, exist_ok=True)
    raw = os.path.join(args.out, "raw.jsonl")
    done = set()
    if os.path.exists(raw):
        with open(raw) as f:
            done = {json.loads(line)["group"] for line in f}
    todo = queue.Queue()
    for g in range(args.n // args.per_call):
        if g not in done:
            todo.put(g)
    print(f"{todo.qsize()} calls to make, {len(done)} done", flush=True)
    lock, failures, stopped = threading.Lock(), {}, set()
    workdir = tempfile.mkdtemp(prefix="synth-")  # agents run in an empty folder

    def worker(name):
        argv, _ = BACKENDS[name]
        while name not in stopped:
            try:
                g = todo.get_nowait()
            except queue.Empty:
                return
            specs = group(g, args.per_call, args.seed)
            out_file = os.path.join(workdir, f"{name}-{g}.txt")
            cmd = [a.replace("{out}", out_file) for a in argv] + [call_prompt(specs)]
            t = time.time()
            try:
                p = subprocess.run(cmd, cwd=workdir, capture_output=True, text=True, timeout=900)
                out, err = p.stdout, p.stderr
                if name == "codex" and os.path.exists(out_file):
                    with open(out_file) as f:
                        out = f.read()
                notes = split_notes(out, len(specs)) if p.returncode == 0 else {}
            except subprocess.TimeoutExpired:
                notes, err = {}, "timeout"
            with lock:
                if not notes:
                    todo.put(g)
                    failures[name] = failures.get(name, 0) + 1
                    print(f"{name}: call failed ({failures[name]} in a row): {err.strip()[-300:]}", flush=True)
                    if failures[name] >= 5:
                        stopped.add(name)
                        print(f"{name}: stopped", flush=True)
                    continue
                failures[name] = 0
                with open(raw, "a") as f:
                    f.write(json.dumps({"group": g, "backend": name, "seconds": round(time.time() - t, 1),
                                        "notes": {str(k): v for k, v in notes.items()}}, ensure_ascii=False) + "\n")
                done.add(g)
                if len(done) % 20 == 0:
                    print(f"{len(done)} calls done, {todo.qsize()} left", flush=True)
                if name == "codex" and (codex_percent() or 0) >= args.codex_percent:
                    stopped.add(name)
                    print(f"codex: weekly limit at {args.codex_percent}%, stopped", flush=True)

    threads = [threading.Thread(target=worker, args=(b,)) for b in args.backends for _ in range(BACKENDS[b][1])]
    for th in threads:
        th.start()
    for th in threads:
        th.join()
    print(f"finished: {len(done)} calls done, {todo.qsize()} left, stopped: {sorted(stopped)}")


def collect(args):
    counts, seen_lines = {}, set()
    with open(os.path.join(args.out, "raw.jsonl")) as f, open(os.path.join(args.out, "synthetic.jsonl"), "w") as out:
        for line in f:
            r = json.loads(line)
            specs = group(r["group"], args.per_call, args.seed)
            for k, raw_text in r["notes"].items():
                text = clean(raw_text)
                lines = {" ".join(x.lower().split()) for x in (text or "").split("\n") if len(x.strip()) > 20}
                verdict = ("chatty or short" if text is None else
                           "near-duplicate" if lines and len(lines & seen_lines) > len(lines) / 2 else "kept")
                counts[verdict] = counts.get(verdict, 0) + 1
                if verdict == "kept":
                    seen_lines |= lines
                    meta = specs[int(k) - 1][1] | {"backend": r["backend"]}
                    lang = guess_lang(text)  # models sometimes switch language inside a multi-note call
                    counts["language switched"] = counts.get("language switched", 0) + (lang != meta["lang"])
                    out.write(json.dumps({"text": text, **meta, "lang": lang or meta["lang"]}, ensure_ascii=False) + "\n")
    print(counts)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("command", choices=["preview", "run", "collect"])
    ap.add_argument("out", nargs="?")
    ap.add_argument("--n", type=int, default=5, help="notes in total")
    ap.add_argument("--per-call", type=int, default=5)
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--backends", nargs="*", default=list(BACKENDS))
    ap.add_argument("--codex-percent", type=float, default=50, help="stop Codex at this weekly used_percent")
    args = ap.parse_args()
    if args.command == "preview":
        print(call_prompt(group(0, args.per_call, args.seed)))
    else:
        {"run": run, "collect": collect}[args.command](args)


if __name__ == "__main__":
    assert split_notes("===== NOTE 1 =====\n# A\nx\n===== NOTE 2 =====\nb\n", 2) == {1: "# A\nx", 2: "b"}
    main()
