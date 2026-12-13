"""Kaggle GPU kernel: run the jobs in the attached dataset's jobs.json, one worker per GPU (PLAN.md §5).

The dataset (fri3dl/noted-autocomplete-rows) holds <arm>/{train,heldout}/ from data/tokenize_arm.py and jobs.json:
    [{"name": "lfm-P-1e-4", "arm": "lfm-P", "lr": 1e-4, "tokens": 4e6, "save": false}, ...]
Each job writes /kaggle/working/<name>/log.jsonl (train and held-out loss) and, with "save", the model in fp16.
No secrets needed: base models are public, outputs are fetched with `kaggle kernels output`.
"""
import glob
import json
import math
import os
import subprocess
import sys
import time
import traceback

import numpy as np

SEQ, BATCH, MICRO = 1024, 32, 4  # 32 rows x 1024 tokens per optimizer step
EVAL_ROWS, EVALS = 256, 8
OUT = "/kaggle/working"


def data_dir():
    return os.path.dirname(glob.glob("/kaggle/input/**/jobs.json", recursive=True)[0])


def load(path):
    tokens = np.concatenate([np.load(f) for f in sorted(glob.glob(f"{path}/tokens-*.npy"))])
    mask = np.concatenate([np.load(f) for f in sorted(glob.glob(f"{path}/mask-*.npy"))])
    return tokens, mask


def masked_loss(model, x, m, torch):
    with torch.autocast("cuda", dtype=torch.float16):
        logits = model(input_ids=x).logits[:, :-1]
    losses = torch.nn.functional.cross_entropy(logits.float().reshape(-1, logits.size(-1)), x[:, 1:].reshape(-1),
                                               reduction="none")
    weight = m[:, 1:].reshape(-1).float()
    return (losses * weight).sum(), weight.sum()


def train(job, gpu):
    import torch
    from transformers import AutoModelForCausalLM, AutoTokenizer

    dev = f"cuda:{gpu}"
    arm = os.path.join(data_dir(), job["arm"])
    meta = json.load(open(f"{arm}/train/meta.json"))
    tokens, mask = load(f"{arm}/train")
    held_tokens, held_mask = load(f"{arm}/heldout")
    held_tokens, held_mask = held_tokens[:EVAL_ROWS], held_mask[:EVAL_ROWS]
    steps = int(job["tokens"] // (BATCH * SEQ))
    assert steps * BATCH <= len(tokens), f"{job['name']}: {steps * BATCH} rows needed, {len(tokens)} available"

    torch.manual_seed(0)
    model = AutoModelForCausalLM.from_pretrained(meta["model"], torch_dtype=torch.float32).to(dev)
    if meta["vocab"] > model.get_input_embeddings().num_embeddings:  # SmolLM2's added FIM tokens
        model.resize_token_embeddings(meta["vocab"])
    opt = torch.optim.AdamW(model.parameters(), lr=job["lr"], betas=(0.9, 0.95), weight_decay=0.1)
    warmup = max(1, steps // 50)
    sched = torch.optim.lr_scheduler.LambdaLR(opt, lambda s: min(1, (s + 1) / warmup) * (
        0.1 + 0.9 * 0.5 * (1 + math.cos(math.pi * min(1.0, s / steps)))))
    scaler = torch.amp.GradScaler()
    out = os.path.join(OUT, job["name"])
    os.makedirs(out, exist_ok=True)
    log = open(f"{out}/log.jsonl", "w")

    def evaluate(step):
        model.eval()
        total = count = 0.0
        with torch.no_grad():
            for i in range(0, len(held_tokens), MICRO):
                x = torch.from_numpy(held_tokens[i:i + MICRO].astype(np.int64)).to(dev)
                m = torch.from_numpy(held_mask[i:i + MICRO]).to(dev)
                s, c = masked_loss(model, x, m, torch)
                total, count = total + s.item(), count + c.item()
        model.train()
        row = {"step": step, "heldout_loss": total / max(count, 1)}
        log.write(json.dumps(row) + "\n")
        log.flush()
        return row

    evaluate(0)
    start, nonfinite = time.time(), 0
    for step in range(steps):
        step_loss = 0.0
        for k in range(BATCH // MICRO):
            i = step * BATCH + k * MICRO
            x = torch.from_numpy(tokens[i:i + MICRO].astype(np.int64)).to(dev)
            m = torch.from_numpy(mask[i:i + MICRO]).to(dev)
            s, c = masked_loss(model, x, m, torch)
            loss = s / c.clamp(min=1) / (BATCH // MICRO)
            scaler.scale(loss).backward()
            step_loss += loss.item()
        nonfinite += not math.isfinite(step_loss)
        scaler.unscale_(opt)
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        scaler.step(opt)
        scaler.update()
        opt.zero_grad(set_to_none=True)
        sched.step()
        if step % 20 == 0:
            log.write(json.dumps({"step": step, "train_loss": step_loss, "lr": sched.get_last_lr()[0],
                                  "tokens_per_s": round((step + 1) * BATCH * SEQ / (time.time() - start))}) + "\n")
            log.flush()
        if (step + 1) % max(1, steps // EVALS) == 0 and step + 1 < steps:
            evaluate(step + 1)
        if time.time() - start > job.get("max_hours", 1e9) * 3600:  # save before Kaggle's 12 h session limit
            print(f"{job['name']}: time limit at step {step + 1} of {steps}", flush=True)
            steps = step + 1
            break
    final = evaluate(steps) | {"name": job["name"], "steps": steps, "nonfinite_steps": nonfinite,
                               "hours": round((time.time() - start) / 3600, 2)}
    if job.get("save"):
        model.half().save_pretrained(f"{out}/model")
        AutoTokenizer.from_pretrained(f"{arm}/train/tokenizer").save_pretrained(f"{out}/model")
    print(json.dumps(final), flush=True)
    return final


def main():
    if len(sys.argv) > 1:  # worker: python train.py <gpu> <job index> ...
        jobs = json.load(open(os.path.join(data_dir(), "jobs.json")))
        failed = []
        for i in sys.argv[2:]:
            try:
                train(jobs[int(i)], int(sys.argv[1]))
            except Exception:  # one broken job must not cost the rest of this GPU's queue
                traceback.print_exc()
                failed.append(jobs[int(i)]["name"])
        assert not failed, f"failed jobs: {failed}"
        return
    subprocess.run([sys.executable, "-m", "pip", "install", "-q", "-U", "transformers>=4.57", "accelerate"],
                   check=True)
    import torch
    jobs = json.load(open(os.path.join(data_dir(), "jobs.json")))
    gpus = torch.cuda.device_count()
    # Greedy split by token budget so both GPUs finish around the same time.
    load_per_gpu, plan = [0.0] * gpus, [[] for _ in range(gpus)]
    for i in sorted(range(len(jobs)), key=lambda i: -jobs[i]["tokens"]):
        g = load_per_gpu.index(min(load_per_gpu))
        plan[g].append(str(i))
        load_per_gpu[g] += jobs[i]["tokens"]
    print(f"{len(jobs)} jobs on {gpus} GPUs: {plan}", flush=True)
    # model.train() fetches hub kernels and verifies them with sigstore; a shared cache made two workers collide.
    workers = [subprocess.Popen([sys.executable, "-u", sys.argv[0], str(g), *plan[g]],
                                env=os.environ | {"XDG_DATA_HOME": f"/tmp/xdg-{g}", "XDG_CACHE_HOME": f"/tmp/xdg-cache-{g}"})
               for g in range(gpus) if plan[g]]
    codes = [w.wait() for w in workers]
    results = [json.loads(line) for f in glob.glob(f"{OUT}/*/log.jsonl") for line in open(f)]
    json.dump(results, open(f"{OUT}/results.json", "w"))
    assert not any(codes), f"worker exit codes {codes}"


if __name__ == "__main__":
    main()
