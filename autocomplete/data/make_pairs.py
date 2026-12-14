"""Stage C preference pairs (PLAN.md §5): for held-out cases the judge saw, an accepted suggestion against a rejected
one, and for cases that should stay silent, stopping at once against a suggestion. Only documents with an even
crc32 are used; the odd half stays held out for the Stage C eval (`--split odd` lists those case ids).

    python3 make_pairs.py out/heldout-cases.jsonl out/eval-stagea/judged-sonnet.jsonl out/eval-stage*/*heldout.jsonl \
        --out out/pairs-stagec/pairs.jsonl
"""
import argparse
import json
import random
import zlib
from collections import defaultdict

PER_CASE = 4


def train_half(case_id):
    return zlib.crc32(case_id.rsplit("-", 1)[0].encode()) % 2 == 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cases")
    ap.add_argument("verdicts")
    ap.add_argument("results", nargs="*", help="run_eval.py outputs: rejected suggestions for silent cases")
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    cases = {c["id"]: c for c in map(json.loads, open(args.cases, encoding="utf-8"))}
    judged = defaultdict(lambda: ([], []))
    for v in map(json.loads, open(args.verdicts, encoding="utf-8")):
        if v["output"] not in judged[v["id"]][v["accept"]]:
            judged[v["id"]][v["accept"]].append(v["output"])
    spoke = defaultdict(set)
    for path in args.results:
        for r in map(json.loads, open(path, encoding="utf-8")):
            if cases[r["id"]]["category"] == "silent" and r["output"].strip():
                spoke[r["id"]].add(r["output"])
    pairs = []
    for case_id, case in cases.items():
        if not train_half(case_id):
            continue
        rng = random.Random(case_id)
        rejected, accepted = judged[case_id]
        if case["category"] == "silent":
            accepted, rejected = ["\n"], sorted(spoke[case_id])
        rng.shuffle(rejected)
        for k, bad in enumerate(rejected[:PER_CASE]):
            if accepted:
                pairs.append({"id": case_id, "prefix": case["prefix"][-2000:], "chosen": accepted[k % len(accepted)],
                              "rejected": bad})
    random.Random(0).shuffle(pairs)
    with open(args.out, "w", encoding="utf-8") as f:
        f.writelines(json.dumps(p, ensure_ascii=False) + "\n" for p in pairs)
    silent = sum(p["chosen"] == "\n" for p in pairs)
    print(f"{len(pairs)} pairs from {len({p['id'] for p in pairs})} cases, {silent} of them for silent cases")


if __name__ == "__main__":
    main()
