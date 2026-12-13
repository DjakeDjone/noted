"""Fits the acceptance filter (PLAN.md §7): a logistic regression that says whether to show a suggestion.

Inputs: a run_eval.py --probs result and judge.py's cached verdicts (labels; no new judge calls).
Only the generated tokens' log-probabilities are used (the line type and the character before the
caret added nothing: AUC 0.805 either way). Prints how often suggestions show and how often they are wrong, per
threshold, from 5-fold cross-validation by document, and writes the weights fitted on everything.

    python3 filter.py ../data/out/eval-stagea/lfm-P-IQ4_XS.probs.heldout.jsonl \
        ../data/out/eval-stagea/judged-sonnet.jsonl --out filter.json
"""
import argparse
import json
import sys
import zlib

import numpy as np

NAMES = ["mean logprob", "min logprob", "first logprob", "tokens"]


def features(logprobs):
    """The same four numbers as `confident` in src/complete.rs."""
    lp = logprobs or [0.0]
    return [sum(lp) / len(lp), min(lp), lp[0], len(lp)]


def fit(x, y, l2=1.0, steps=50):
    """Newton's method on the L2-regularized log loss; x already has a column of ones."""
    w = np.zeros(x.shape[1])
    for _ in range(steps):
        p = 1 / (1 + np.exp(-x @ w))
        grad = x.T @ (p - y) + l2 * np.r_[0, w[1:]]
        hess = (x * (p * (1 - p))[:, None]).T @ x + l2 * np.diag(np.r_[0, np.ones(len(w) - 1)])
        w -= np.linalg.solve(hess, grad)
    return w


def selftest():
    rng = np.random.default_rng(0)
    x = np.c_[np.ones(2000), rng.normal(size=2000)]
    y = (rng.random(2000) < 1 / (1 + np.exp(-(0.5 + 2 * x[:, 1])))).astype(float)
    w = fit(x, y, l2=0.0)
    assert abs(w[0] - 0.5) < 0.2 and abs(w[1] - 2) < 0.3, w
    print("selftest passed")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("results", nargs="?")
    ap.add_argument("verdicts", nargs="?")
    ap.add_argument("--out")
    ap.add_argument("--selftest", action="store_true")
    args = ap.parse_args()
    if args.selftest:
        return selftest()
    verdicts = {(v["id"], v["output"]): v["accept"] for v in map(json.loads, open(args.verdicts, encoding="utf-8"))}
    rows = [r for r in map(json.loads, open(args.results, encoding="utf-8")) if r["output"].strip()]
    n_cases = sum(1 for _ in open(args.results, encoding="utf-8"))
    rows = [r for r in rows if verdicts.get((r["id"], r["output"])) is not None]
    x = np.array([features(r["logprobs"]) for r in rows])
    y = np.array([float(verdicts[(r["id"], r["output"])]) for r in rows])
    mean, std = x.mean(0), x.std(0) + 1e-9
    z = np.c_[np.ones(len(x)), (x - mean) / std]
    print(f"{len(rows)} judged suggestions of {n_cases} cases, {100 * y.mean():.1f} % accepted")

    # Cross-validated scores, folds by document so a note's cuts stay together.
    docs = np.array([zlib.crc32(r["id"].rsplit("-", 1)[0].encode()) % 5 for r in rows])
    score = np.zeros(len(rows))
    for k in range(5):
        w = fit(z[docs != k], y[docs != k])
        score[docs == k] = 1 / (1 + np.exp(-z[docs == k] @ w))
    auc = (np.argsort(np.argsort(score))[y == 1].sum() - y.sum() * (y.sum() - 1) / 2) / (y.sum() * (len(y) - y.sum()))
    print(f"cross-validated AUC {auc:.3f}\n")
    print(f"{'threshold':>9} {'shown % of cases':>16} {'accepted % of shown':>19} {'wrong % of cases':>16} {'accepted per 100':>16}")
    for t in [0.0, 0.1, 0.15, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6]:
        shown = score >= t
        print(f"{t:>9.2f} {100 * shown.sum() / n_cases:>16.1f} {100 * y[shown].mean() if shown.any() else 0:>19.1f}"
              f" {100 * (shown & (y == 0)).sum() / n_cases:>16.1f} {100 * (shown & (y == 1)).sum() / n_cases:>16.1f}")

    w = fit(z, y)
    print("\nweights (standardized):", {n: round(float(v), 3) for n, v in zip(["bias"] + NAMES, w)})
    if args.out:
        # On raw features: p = sigmoid(bias + sum(weight * feature)).
        raw = w[1:] / std
        json.dump({"features": NAMES, "weights": raw.round(6).tolist(), "bias": round(float(w[0] - raw @ mean), 6)},
                  open(args.out, "w"), indent=1)


if __name__ == "__main__":
    sys.exit(main())
