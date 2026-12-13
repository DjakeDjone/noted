"""LLM judge (PLAN.md §6.3): would the writer press Tab on each suggestion? Runs `claude -p` on the subscription.

    python judge.py CASES RESULTS... --cache judged.jsonl
    python judge.py --selftest

RESULTS are run_eval.py --out files. Each distinct (case, suggestion) is judged once and cached, so models that agree
cost nothing extra. Empty suggestions are not judged (nothing is shown); silent cases are scored by run_eval.py.
The judge sees what the writer actually typed, so a fluent but wrong fact ("Tuesday" for "Thursday") is rejected.
"""
import argparse
import json
import os
import re
import subprocess
import tempfile
import threading
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor

# A one-line system prompt replaces Claude Code's default one, which is most of each call's tokens.
ARGV = ["claude", "-p", "--tools", "", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", "local",
        "--system-prompt", "You label autocomplete suggestions. Follow the user's format exactly.", "--effort", "low"]
PROMPT = """You judge inline autocomplete in a Markdown note editor. Each item shows the note around the cursor \
(⟦CURSOR⟧), the grey suggestion that would be inserted there, and what the writer actually typed next.

Would the writer press Tab to accept the suggestion as-is? Say yes if it says what they meant, even in other words, or \
is a correct start of it that they would keep typing after. Say no if it is wrong, off-topic, repeats text after the \
cursor, breaks the Markdown, or would need deleting.

Answer with exactly one line per item, `<number> yes` or `<number> no`, nothing else.

"""
BATCH = 40


def item(n, case, out):
    return (f"=== {n} ===\n{case['prefix'][-800:]}⟦CURSOR⟧{case['suffix'][:200]}\n"
            f"--- suggestion: {json.dumps(out, ensure_ascii=False)}\n"
            f"--- writer typed: {json.dumps(case['expected'], ensure_ascii=False)}\n")


def parse(text, n):
    verdicts = {int(k): v == "yes" for k, v in re.findall(r"(?m)^\s*(\d+)\W*\s*(yes|no)\b", text.lower())}
    return {k: v for k, v in verdicts.items() if 1 <= k <= n}


def selftest():
    assert parse("1 yes\n2 no\n3: Yes\n9 yes", 3) == {1: True, 2: False, 3: True}
    assert parse("Here you go\n1 no", 2) == {1: False}
    print("selftest passed")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cases", nargs="?")
    ap.add_argument("results", nargs="*")
    ap.add_argument("--cache", default="judged.jsonl")
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--model", default="claude-haiku-5-5")
    ap.add_argument("--selftest", action="store_true")
    args = ap.parse_args()
    if args.selftest:
        return selftest()

    cases = {c["id"]: c for c in map(json.loads, open(args.cases, encoding="utf-8"))}
    runs = {p: [json.loads(line) for line in open(p, encoding="utf-8")] for p in args.results}
    cache = {}
    if os.path.exists(args.cache):
        for line in open(args.cache, encoding="utf-8"):
            r = json.loads(line)
            cache[(r["id"], r["output"])] = r["accept"]
    pending = sorted({(r["id"], r["output"]) for rows in runs.values() for r in rows
                      if r["category"] != "silent" and r["output"].strip()} - cache.keys())
    print(f"{len(pending)} suggestions to judge, {len(cache)} cached", flush=True)
    lock, workdir = threading.Lock(), tempfile.mkdtemp(prefix="judge-")

    def judge(batch):
        prompt = PROMPT + "\n".join(item(i + 1, cases[k[0]], k[1]) for i, k in enumerate(batch))
        try:
            p = subprocess.run(ARGV + ["--model", args.model, prompt], cwd=workdir, capture_output=True, text=True, timeout=600)
            verdicts = parse(p.stdout, len(batch)) if p.returncode == 0 else {}
            if not verdicts:
                print(f"no verdicts (exit {p.returncode}): {(p.stderr or p.stdout).strip()[:200]}", flush=True)
        except subprocess.TimeoutExpired:
            verdicts = {}
        with lock, open(args.cache, "a", encoding="utf-8") as f:
            for i, accept in verdicts.items():
                cache[batch[i - 1]] = accept
                f.write(json.dumps({"id": batch[i - 1][0], "output": batch[i - 1][1], "accept": accept},
                                   ensure_ascii=False) + "\n")
            done = len(cache)
        if done // 500 != (done - len(verdicts)) // 500:
            print(f"{done} judged", flush=True)

    for _ in range(3):  # retry items a reply skipped
        todo = [k for k in pending if k not in cache]
        if not todo:
            break
        with ThreadPoolExecutor(args.workers) as pool:
            list(pool.map(judge, [todo[i:i + BATCH] for i in range(0, len(todo), BATCH)]))

    print(f"\n{'results':<28} {'n':>5} {'accept %':>8} {'reject %':>8} {'empty %':>7} {'unjudged':>8}  accept % en / de / "
          f"end of note / end of line / mid-line")
    for path, rows in runs.items():
        groups = defaultdict(list)
        for r in rows:
            if r["category"] == "silent":
                continue
            c = cases[r["id"]]
            shown = bool(r["output"].strip())
            verdict = "empty" if not shown else {True: "accept", False: "reject", None: "unjudged"}[cache.get((r["id"], r["output"]))]
            position = ("end of note" if not c["suffix"].strip() else "end of line" if c["suffix"].startswith("\n")
                        else "mid-line")
            for g in ("all", c.get("lang", "en"), position):
                groups[g].append(verdict)
        pct = lambda g, v: 100 * groups[g].count(v) / max(1, len(groups[g]))
        print(f"{os.path.basename(path):<28} {len(groups['all']):>5} {pct('all', 'accept'):>8.1f} "
              f"{pct('all', 'reject'):>8.1f} {pct('all', 'empty'):>7.1f} {pct('all', 'unjudged'):>8.1f}  "
              + " / ".join(f"{pct(g, 'accept'):.1f}" for g in ("en", "de", "end of note", "end of line", "mid-line")))


if __name__ == "__main__":
    main()
