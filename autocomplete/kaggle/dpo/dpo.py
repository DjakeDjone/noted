"""Kaggle GPU kernel, Stage C (PLAN.md §5): DPO of the Stage B model on judged suggestion pairs (data/make_pairs.py).

The dataset (fri3dl/noted-autocomplete-dpo, kernel fri3dl/noted-autocomplete-stage-c) holds pairs.jsonl and model/ (Stage B, fp16). One job per GPU, by lr.
Each job writes /kaggle/working/<name>/log.jsonl (loss, and preference accuracy on held-back cases) and model/.
"""
import glob
import json
import math
import os
import random
import subprocess
import sys
import zlib

JOBS = [{"name": "dpo-1e-06", "lr": 1e-6}, {"name": "dpo-3e-06", "lr": 3e-6}]
BETA, EPOCHS, ACCUM, MAX_PROMPT = 0.1, 2, 16, 768
OUT = "/kaggle/working"


def train(job, gpu):
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    dev = f"cuda:{gpu}"
    data = os.path.dirname(glob.glob("/kaggle/input/**/pairs.jsonl", recursive=True)[0])
    tok = AutoTokenizer.from_pretrained(f"{data}/model")
    bos = tok("", add_special_tokens=True)["input_ids"]
    ids = lambda text: tok(text, add_special_tokens=False)["input_ids"]
    pairs = [json.loads(line) for line in open(f"{data}/pairs.jsonl", encoding="utf-8")]
    rows = [(bos + ids(p["prefix"])[-MAX_PROMPT:], ids(p["chosen"]), ids(p["rejected"]), p["id"]) for p in pairs]
    held = lambda case_id: zlib.crc32(case_id.encode()) % 10 == 0
    train_rows, held_rows = [r for r in rows if not held(r[3])], [r for r in rows if held(r[3])]

    torch.manual_seed(0)
    model = AutoModelForCausalLM.from_pretrained(f"{data}/model", torch_dtype=torch.float32).to(dev)

    def logp(prompt, completion):
        x = torch.tensor([prompt + completion], device=dev)
        with torch.autocast("cuda", dtype=torch.float16):
            logits = model(input_ids=x).logits[0, len(prompt) - 1:-1].float()
        return torch.log_softmax(logits, -1).gather(1, x[0, len(prompt):, None]).sum()

    model.eval()
    with torch.no_grad():  # the reference policy is the starting model
        ref = {id(r): (logp(r[0], r[1]).item(), logp(r[0], r[2]).item()) for r in rows}

    def margin(r):
        return BETA * ((logp(r[0], r[1]) - ref[id(r)][0]) - (logp(r[0], r[2]) - ref[id(r)][1]))

    out = os.path.join(OUT, job["name"])
    os.makedirs(out, exist_ok=True)
    log = open(f"{out}/log.jsonl", "w")

    def evaluate(step):
        model.eval()
        with torch.no_grad():
            m = [margin(r).item() for r in held_rows]
        model.train()
        row = {"step": step, "held_accuracy": sum(v > 0 for v in m) / len(m),
               "held_loss": sum(math.log1p(math.exp(-v)) for v in m) / len(m)}
        log.write(json.dumps(row) + "\n")
        log.flush()
        print(job["name"], row, flush=True)

    opt = torch.optim.AdamW(model.parameters(), lr=job["lr"], weight_decay=0.0)
    steps = EPOCHS * len(train_rows) // ACCUM
    sched = torch.optim.lr_scheduler.LambdaLR(opt, lambda s: min(1, (s + 1) / 10) * max(0.0, 1 - s / steps))
    scaler = torch.amp.GradScaler()
    evaluate(0)
    model.train()
    order, step, total = [], 0, 0.0
    for epoch in range(EPOCHS):
        order = train_rows[:]
        random.Random(epoch).shuffle(order)
        for i, r in enumerate(order):
            loss = -torch.nn.functional.logsigmoid(margin(r)) / ACCUM
            scaler.scale(loss).backward()
            total += loss.item()
            if (i + 1) % ACCUM == 0:
                scaler.unscale_(opt)
                torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
                scaler.step(opt)
                scaler.update()
                opt.zero_grad(set_to_none=True)
                sched.step()
                step += 1
                if step % 10 == 0:
                    log.write(json.dumps({"step": step, "train_loss": total / 10}) + "\n")
                    total = 0.0
        evaluate(step)
    model.half().save_pretrained(f"{out}/model")
    tok.save_pretrained(f"{out}/model")


def main():
    if len(sys.argv) > 1:
        return train(JOBS[int(sys.argv[2])], int(sys.argv[1]))
    subprocess.run([sys.executable, "-m", "pip", "install", "-q", "-U", "transformers>=4.57", "accelerate"], check=True)
    import torch
    gpus = max(1, torch.cuda.device_count())
    workers = [subprocess.Popen([sys.executable, "-u", sys.argv[0], str(j % gpus), str(j)],
                                env=os.environ | {"XDG_CACHE_HOME": f"/tmp/xdg-cache-{j}"}) for j in range(len(JOBS))]
    codes = [w.wait() for w in workers]
    assert not any(codes), f"worker exit codes {codes}"


if __name__ == "__main__":
    main()
