"""Eval cases from the held-out documents, in eval/run_eval.py's format.

    python make_heldout.py CORPUS heldout.jsonl --per-lang 1500

At most two cases per document; category is the case kind (line / silent / mid), plus "source" for slicing.
"""
import argparse
import glob
import gzip
import json
import os
import random

from cuts import heldout_case


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("corpus")
    ap.add_argument("out")
    ap.add_argument("--per-lang", type=int, default=1500)
    ap.add_argument("--per-doc", type=int, default=2)
    args = ap.parse_args()

    docs = {"en": [], "de": []}
    for path in sorted(glob.glob(os.path.join(args.corpus, "heldout", "*.jsonl.gz"))):
        with gzip.open(path, "rt") as f:
            for line in f:
                d = json.loads(line)
                docs[d["lang"]].append(d)
    cases = []
    for lang, pool in docs.items():
        # Each source gets an equal turn, so a big source can't crowd out notes and prompts.
        by_source = {}
        for d in pool:
            by_source.setdefault(d["source"], []).append(d)
        for p in by_source.values():
            random.Random(lang).shuffle(p)
        queues, n = [iter(p) for _, p in sorted(by_source.items())], 0
        while queues and n < args.per_lang:
            for q in list(queues):
                d = next(q, None)
                if d is None:
                    queues.remove(q)
                    continue
                for k in range(args.per_doc):
                    c = heldout_case(d["text"], random.Random(f"{d['id']}:heldout:{k}"))
                    if c and n < args.per_lang:
                        cases.append({"id": f"{d['source']}-{d['id']}-{k}", "category": c.pop("kind"), "lang": lang,
                                      "source": d["source"], **c})
                        n += 1
        print(lang, n, "cases from", {s: len(p) for s, p in by_source.items()}, "documents")
    with open(args.out, "w") as f:
        for c in cases:
            f.write(json.dumps(c, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
