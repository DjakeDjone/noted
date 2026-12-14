"""Scores a GGUF autocomplete model on cases.jsonl through a running llama-server.

    llama-server -m model.gguf --port 8080 -t 4 -c 1024
    python run_eval.py --template '>>SUFFIX<<{suffix}>>PREFIX<<{prefix}>>MIDDLE<<'
    python run_eval.py --selftest

The template is the model's fill-in-the-middle prompt; {prefix} and {suffix} are the text around the cursor.
Each case's answer is a single line: generation stops at a newline, like the editor's ghost text.
"""

import argparse, json, re, statistics, sys, time, urllib.request
from collections import defaultdict


def score(out, case):
    """(ok, shown_wrong, saved): ok is an exact, accepted or format-matching answer; shown_wrong a visible suggestion
    that is not ok; saved the share of the best answer the suggestion types, cut back to a word boundary."""
    out = out.rstrip()
    answers = [a.rstrip() for a in [case.get("expected"), *case.get("accept", [])] if a is not None]
    if answers == [""]:
        return out.strip() == "", out.strip() != "", None
    ok = out in answers or bool(case.get("regex") and re.search(case["regex"], out))
    saved = None
    if answers:
        best = 0.0
        for answer in answers:
            n = 0
            while n < min(len(out), len(answer)) and out[n] == answer[n]:
                n += 1
            if n < len(out) and n < len(answer):  # diverged mid-way: the user accepts up to the last word boundary
                n = max((i + 1 for i in range(n) if not answer[i].isalnum()), default=0)
            best = max(best, n / len(answer))
        saved = 1.0 if ok else best
    return ok, out.strip() != "" and not ok, saved


def complete(server, prompt, max_tokens, probs=False):
    body = json.dumps({"prompt": prompt, "n_predict": max_tokens, "temperature": 0, "stop": ["\n"],
                       "cache_prompt": False, "n_probs": 2 if probs else 0}).encode()
    request = urllib.request.Request(server + "/completion", body, {"Content-Type": "application/json"})
    start = time.perf_counter()
    with urllib.request.urlopen(request, timeout=60) as response:
        reply = json.load(response)
    steps = reply.get("completion_probabilities", [])
    # Each token, its log-probability and the best other token's, for the filter's margin and the cut (filter.py).
    logprobs = {"logprobs": [p["logprob"] for p in steps], "tokens": [p["token"] for p in steps],
                "seconds": [max((t["logprob"] for t in p.get("top_logprobs", []) if t["id"] != p["id"]), default=-99.0)
                            for p in steps]}
    return reply["content"], (time.perf_counter() - start) * 1000, reply.get("timings", {}), logprobs


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cases", default=__file__.rsplit("/", 1)[0] + "/cases.jsonl")
    parser.add_argument("--server", default="http://127.0.0.1:8080")
    parser.add_argument("--template", help="FIM prompt with {prefix} and {suffix}")
    parser.add_argument("--prefix-chars", type=int, default=2000, help="context kept before the cursor, as in the app")
    parser.add_argument("--suffix-chars", type=int, default=600)
    parser.add_argument("--max-tokens", type=int, default=32)
    parser.add_argument("--heal-space", action="store_true", help="for untuned models: see the comment in main()")
    parser.add_argument("--out", help="write each case's suggestion here, e.g. for an LLM judge")
    parser.add_argument("--probs", action="store_true", help="record each generated token's log-probability in --out")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args()
    if args.selftest:
        return selftest()
    if not args.template or "{prefix}" not in args.template:
        parser.error("--template needs {prefix} (and usually {suffix})")

    cases = [json.loads(line) for line in open(args.cases, encoding="utf-8") if line.strip()]
    by_category, by_lang, by_position = defaultdict(list), defaultdict(list), defaultdict(list)
    rows, wall, engine = [], [], []
    for case in cases:
        prefix, suffix = case["prefix"][-args.prefix_chars:], case["suffix"][:args.suffix_chars]
        # replace, not format: notes are full of braces
        # A prompt ending in a bare space is rare in pretraining (the space belongs to the next word's token), so
        # untuned models answer with digits. --heal-space lets the model write that space itself.
        heal = args.heal_space and prefix.endswith(" ")
        prompt = args.template.replace("{suffix}", suffix).replace("{prefix}", prefix[:-1] if heal else prefix)
        out, ms, timings, logprobs = complete(args.server, prompt, args.max_tokens, args.probs)
        if heal:
            out = out[1:] if out.startswith(" ") else out and "\0" + out  # no space: it doesn't fit the text
        ok, wrong, saved = score(out, case)
        by_category[case["category"]].append((ok, wrong, saved))
        by_lang[case.get("lang", "en")].append((ok, wrong, saved))
        position = "end of note" if not case["suffix"].strip() else "end of line" if case["suffix"].startswith("\n") else "mid-line"
        by_position[position].append((ok, wrong, saved))
        wall.append(ms)
        if timings:
            engine.append(timings.get("prompt_ms", 0) + timings.get("predicted_ms", 0))
        rows.append({"id": case["id"], "category": case["category"], "output": out, "ok": ok, "wrong": wrong, "saved": saved}
                    | (logprobs if args.probs else {}))
        print(f"{'ok ' if ok else 'BAD' if wrong else ' - '} {case['id']:<20} {out!r}")

    def line(name, results):
        n = len(results)
        saved = [s for _, _, s in results if s is not None]
        print(f"{name:<12} {n:>4} {100 * sum(r[0] for r in results) / n:>6.1f} {100 * sum(r[1] for r in results) / n:>7.1f}"
              f" {100 * statistics.mean(saved) if saved else float('nan'):>7.1f}")

    print(f"\n{'category':<12} {'n':>4} {'ok %':>6} {'wrong %':>7} {'saved %':>7}")
    for category in sorted(by_category):
        line(category, by_category[category])
    for lang in sorted(by_lang):
        line(f"lang {lang}", by_lang[lang])
    for position in sorted(by_position):
        line(position, by_position[position])
    line("ALL", [r for results in by_category.values() for r in results])
    p95 = lambda xs: sorted(xs)[min(len(xs) - 1, int(0.95 * len(xs)))]
    print(f"\nlatency ms: wall p50 {statistics.median(wall):.0f}, p95 {p95(wall):.0f}"
          + (f"; engine p50 {statistics.median(engine):.0f}, p95 {p95(engine):.0f}" if engine else ""))
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            f.writelines(json.dumps(row, ensure_ascii=False) + "\n" for row in rows)


def selftest():
    exact = {"expected": "nata.", "accept": ["nata"]}
    assert score("nata.", exact) == (True, False, 1.0)
    assert score("nata  ", exact)[0]
    assert score("Belém.", exact)[:2] == (False, True)
    assert score("", exact) == (False, False, 0.0)
    assert score("updated plan.", {"expected": "updated budget."})[2] == len("updated ") / len("updated budget.")
    assert score("DB is slow.", {"expected": "DB is much faster.", "regex": r"^DB\b"})[0]
    assert score("", {"expected": ""}) == (True, False, None)
    assert score(" now", {"expected": ""}) == (False, True, None)
    print("selftest passed")


if __name__ == "__main__":
    sys.exit(main())
