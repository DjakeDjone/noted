"""Turn the corpus into packed training rows for one model and one objective (P = prefix-only, F = FIM).

    python tokenize_arm.py CORPUS OUT --model LiquidAI/LFM2.5-230M-Base --objective P --max-chars 60e6

Both objectives read the same documents in the same order and make the same plain/cut decision and the same cursors
per document (seeded by document id), so arms differ only in model and objective (PLAN.md §5).

Writes OUT/tokens-NNN.npy (uint16, rows x seq), OUT/mask-NNN.npy (uint8, 1 = this token is a training target),
OUT/tokenizer/ (with added FIM tokens, if any) and OUT/meta.json.
"""
import argparse
import gzip
import json
import os
import random

import numpy as np
from transformers import AutoTokenizer

from cuts import example

# Final mix in characters; the share of each source in any prefix of the stream, so --max-chars keeps it.
MIX = {"md": 0.22, "prompts": 0.08, "fw2-de": 0.17, "wiki-de": 0.06, "fwedu-en": 0.10, "cosmo-en": 0.05,
       "synthetic": 0.32, "notes": 0.02}  # notes: your own, ~0.8M characters x 8 passes, runs out after ~1/3
FIM = {  # (prefix, suffix, middle) tokens; SmolLM2 has none, so they are added
    "LiquidAI/": ("<|fim_pre|>", "<|fim_suf|>", "<|fim_mid|>"),
    "Falcon-H1-Tiny-Coder": ("<|prefix|>", "<|suffix|>", "<|middle|>"),  # the only order it was trained on
    "Falcon-H1": (">>PREFIX<<", ">>SUFFIX<<", ">>MIDDLE<<"),
    "SmolLM2": ("<fim_prefix>", "<fim_suffix>", "<fim_middle>"),
}
EOS = {"LiquidAI/": "<|endoftext|>"}  # its tokenizer config says <|im_end|>, the chat turn end; documents end here


def lookup(table, model):
    return next(v for k, v in table.items() if k in model)


def documents(corpus, mix, repeat, split="train"):
    """Interleave sources so every prefix of the stream follows the mix. Yields (doc, pass)."""
    def read(name):
        for p in range(repeat.get(name, 1)):
            with gzip.open(os.path.join(corpus, split, f"{name}.jsonl.gz"), "rt") as f:
                for line in f:
                    yield json.loads(line), p

    live = {n: read(n) for n in mix if os.path.exists(os.path.join(corpus, split, f"{n}.jsonl.gz"))}
    used = dict.fromkeys(live, 0)
    while live:
        name = min(live, key=lambda n: used[n] / mix[n])
        item = next(live[name], None)
        if item is None:
            del live[name]
            continue
        used[name] += len(item[0]["text"])
        yield item


class Packer:
    """Fills rows of `seq` tokens. A cut example never straddles rows (the row is padded instead); plain
    documents flow across rows."""

    def __init__(self, out, seq, pad, shard_rows=16384):
        self.out, self.seq, self.pad, self.shard_rows = out, seq, pad, shard_rows
        self.ids, self.mask, self.rows, self.shards, self.n_rows = [], [], [], 0, 0

    def add(self, ids, mask):
        if len(self.ids) + len(ids) > self.seq:
            self.flush()
        self.ids += ids
        self.mask += mask

    def stream(self, ids):
        while ids:
            room = self.seq - len(self.ids)
            self.ids += ids[:room]
            self.mask += [1] * len(ids[:room])
            ids = ids[room:]
            if len(self.ids) == self.seq:
                self.flush()

    def flush(self, final=False):
        if self.ids:
            n = self.seq - len(self.ids)
            self.rows.append((self.ids + [self.pad] * n, self.mask + [0] * n))
            self.ids, self.mask = [], []
        if self.rows and (final or len(self.rows) == self.shard_rows):
            np.save(os.path.join(self.out, f"tokens-{self.shards:03d}.npy"),
                    np.array([r[0] for r in self.rows], dtype=np.uint16))
            np.save(os.path.join(self.out, f"mask-{self.shards:03d}.npy"),
                    np.array([r[1] for r in self.rows], dtype=np.uint8))
            self.n_rows += len(self.rows)
            self.shards, self.rows = self.shards + 1, []


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("corpus")
    ap.add_argument("out")
    ap.add_argument("--model", required=True)
    ap.add_argument("--objective", choices="PF", required=True)
    ap.add_argument("--max-chars", type=float, default=float("inf"))
    ap.add_argument("--seq", type=int, default=1024)
    ap.add_argument("--plain-rate", type=float, default=0.25, help="share of documents trained on whole")
    ap.add_argument("--chars-per-cut", type=int, default=1500, help="one cut per this many characters, 1..8")
    ap.add_argument("--max-target", type=int, default=256, help="target tokens kept per cut")
    ap.add_argument("--split", default="train", help="heldout: rows for measuring held-out loss (use --repeat with nothing)")
    ap.add_argument("--repeat", nargs="*", default=["synthetic=2", "notes=8"], help="source=passes; each pass cuts anew")
    args = ap.parse_args()

    tok = AutoTokenizer.from_pretrained(args.model)
    fim = lookup(FIM, args.model)
    added = tok.add_special_tokens({"additional_special_tokens": [t for t in fim if t not in tok.get_vocab()]})
    pre, suf, mid = tok.convert_tokens_to_ids(list(fim))
    eos = tok.convert_tokens_to_ids(next((v for k, v in EOS.items() if k in args.model), tok.eos_token))
    bos = tok("", add_special_tokens=True)["input_ids"]  # whatever the model puts first: [bos] or nothing
    assert len(tok) <= 65536, "ids must fit uint16"

    def ids(text):  # literal "<|fim_pre|>" in a document stays text
        return tok(text, add_special_tokens=False, split_special_tokens=True)["input_ids"]

    os.makedirs(args.out, exist_ok=True)
    tok.save_pretrained(os.path.join(args.out, "tokenizer"))
    pad = tok.pad_token_id if tok.pad_token_id is not None else eos
    packer = Packer(args.out, args.seq, pad)
    meta = {k: 0 for k in ("chars", "docs", "plain_docs", "cuts", "skipped_cuts", "tokens", "target_tokens")}
    meta["chars_by_source"] = {}
    for doc, p in documents(args.corpus, MIX, {k: int(v) for k, v in (a.split("=") for a in args.repeat)}, args.split):
        if meta["chars"] >= args.max_chars:
            break
        text = doc["text"]
        meta["chars"] += len(text)
        meta["docs"] += 1
        meta["chars_by_source"][doc["source"]] = meta["chars_by_source"].get(doc["source"], 0) + len(text)
        if random.Random(f"{doc['id']}:{p}").random() < args.plain_rate:
            body = bos + ids(text) + [eos]
            packer.stream(body)
            meta["plain_docs"] += 1
            meta["tokens"] += len(body)
            meta["target_tokens"] += len(body)
            continue
        for k in range(min(8, max(1, len(text) // args.chars_per_cut))):
            prefix, suffix, target = example(text, random.Random(f"{doc['id']}:{p}:{k}"), args.objective == "F")
            target_ids = ids(target)[:args.max_target]  # a cut paragraph-line: the app stops long before this
            if suffix is None:
                head, tail = [], []
            else:
                head, tail = [pre], [suf] + ids(suffix) + [mid]
                target_ids += [eos] if len(target_ids) < args.max_target else []
            room = args.seq - len(bos) - len(head) - len(tail) - len(target_ids)
            if room < 64:  # an over-long line or suffix: nothing useful fits
                meta["skipped_cuts"] += 1
                continue
            context = bos + head + ids(prefix)[-room:] + tail
            packer.add(context + target_ids, [0] * len(context) + [1] * len(target_ids))
            meta["cuts"] += 1
            meta["tokens"] += len(context) + len(target_ids)
            meta["target_tokens"] += len(target_ids)
    packer.flush(final=True)
    meta |= {"model": args.model, "objective": args.objective, "seq": args.seq, "rows": packer.n_rows,
             "plain_rate": args.plain_rate, "fim_tokens": dict(zip(fim, (pre, suf, mid))), "eos": eos, "pad": pad,
             "added_tokens": added, "vocab": len(tok), "mix": MIX, "repeat": args.repeat}
    with open(os.path.join(args.out, "meta.json"), "w") as f:
        json.dump(meta, f, indent=1)
    print(json.dumps(meta))


if __name__ == "__main__":
    main()
