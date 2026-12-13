"""Stage 0 (PLAN.md §5): training speed, memory and fp16 stability of each candidate on one Kaggle T4.

Prints one JSON line per model and writes them to /kaggle/working/stage0.json.
"""
import json, math, subprocess, sys, time

subprocess.run([sys.executable, "-m", "pip", "install", "-q", "-U", "transformers>=4.57", "accelerate", "datasets"], check=True)

import torch
from datasets import load_dataset
from transformers import AutoModelForCausalLM, AutoTokenizer

MODELS = ["LiquidAI/LFM2.5-230M-Base", "HuggingFaceTB/SmolLM2-135M",
          "tiiuae/Falcon-H1-Tiny-Multilingual-100M-Base", "tiiuae/Falcon-H1-Tiny-Coder-90M"]
SEQ, WARMUP, STEPS = 1024, 5, 40


def texts():
    """~2M characters, English and German alternating, as in the real mix."""
    en = load_dataset("HuggingFaceFW/fineweb-edu", "sample-10BT", split="train", streaming=True)
    de = load_dataset("HuggingFaceFW/fineweb-2", "deu_Latn", split="train", streaming=True)
    out, total = [], 0
    for a, b in zip(en, de):
        out += [a["text"], b["text"]]
        total += len(a["text"]) + len(b["text"])
        if total > 2_000_000:
            return out


def run(name, docs):
    tok = AutoTokenizer.from_pretrained(name)
    ids = [i for d in docs for i in tok(d)["input_ids"] + [tok.eos_token_id]]
    rows = torch.tensor(ids[: len(ids) // SEQ * SEQ]).view(-1, SEQ)
    model = AutoModelForCausalLM.from_pretrained(name, torch_dtype=torch.float32).cuda()
    model.train()
    opt = torch.optim.AdamW(model.parameters(), lr=1e-4, betas=(0.9, 0.95), weight_decay=0.1)
    scaler = torch.amp.GradScaler()
    result = {"model": name, "params_m": round(sum(p.numel() for p in model.parameters()) / 1e6, 1),
              "chars_per_token": round(sum(map(len, docs)) / len(ids), 2)}
    for micro in (16, 8, 4, 2):  # the largest micro-batch that fits
        try:
            losses, nonfinite, start = [], 0, None
            torch.cuda.reset_peak_memory_stats()
            for step in range(WARMUP + STEPS):
                if step == WARMUP:
                    torch.cuda.synchronize()
                    start = time.perf_counter()
                batch = rows[(step * micro) % (len(rows) - micro):][:micro].cuda()
                with torch.autocast("cuda", dtype=torch.float16):
                    loss = model(input_ids=batch, labels=batch).loss
                scaler.scale(loss).backward()
                scaler.unscale_(opt)
                torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
                scaler.step(opt)
                scaler.update()
                opt.zero_grad(set_to_none=True)
                value = loss.item()
                nonfinite += not math.isfinite(value)
                losses.append(value)
            torch.cuda.synchronize()
            seconds = time.perf_counter() - start
            result |= {"micro_batch": micro, "tokens_per_s": round(STEPS * micro * SEQ / seconds),
                       "peak_gb": round(torch.cuda.max_memory_allocated() / 1e9, 1), "nonfinite_losses": nonfinite,
                       "loss_first5": round(sum(losses[:5]) / 5, 3), "loss_last5": round(sum(losses[-5:]) / 5, 3),
                       "grad_scale": scaler.get_scale()}
            break
        except torch.OutOfMemoryError:
            opt.zero_grad(set_to_none=True)
            torch.cuda.empty_cache()
    try:  # Falcon-H1 trains much faster with the Mamba kernels; say whether they were used
        from transformers.models.falcon_h1 import modeling_falcon_h1 as falcon
        result["mamba_fast_path"] = bool(getattr(falcon, "is_fast_path_available", False))
    except ImportError:
        pass
    del model, opt
    torch.cuda.empty_cache()
    return result


if __name__ == "__main__":
    print(torch.__version__, torch.cuda.get_device_name(0), flush=True)
    docs = texts()
    results = []
    for name in MODELS:
        try:
            results.append(run(name, docs))
        except Exception as error:  # one broken architecture must not hide the others' numbers
            results.append({"model": name, "error": repr(error)[:500]})
        print(json.dumps(results[-1]), flush=True)
    json.dump(results, open("/kaggle/working/stage0.json", "w"), indent=1)
