"""Progress of the synthetic-note run (local systemd service) and the Kaggle training run, with time estimates.

    python3 autocomplete/progress.py            # once
    python3 autocomplete/progress.py --watch 60 # refresh every 60 s
"""
import argparse
import datetime as dt
import glob
import json
import os
import re
import subprocess
import time

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "data", "out")
KERNEL = "fri3dl/noted-autocomplete-train"
JOBS = os.path.join(OUT, "rows-pilot", "jobs.json")  # local copy of the jobs the kernel runs
TOKENS_PER_S = {"lfm": 4900, "smol": 3250, "f": 3500}  # per T4, smoke test; Falcon estimated
JOB_OVERHEAD_S = 120  # model download, load, held-out evals

B, DIM, GREEN, YELLOW, RED, CYAN, RESET = "\033[1m", "\033[2m", "\033[32m", "\033[33m", "\033[31m", "\033[36m", "\033[0m"


def sh(*cmd, env=None):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=60, env=env).stdout
    except (OSError, subprocess.TimeoutExpired):
        return ""


def bar(fraction, width=32):
    fraction = max(0.0, min(1.0, fraction))
    full = int(fraction * width)
    return f"{GREEN}{'█' * full}{DIM}{'░' * (width - full)}{RESET} {fraction * 100:5.1f} %"


def duration(seconds):
    seconds = int(max(0, seconds))
    d, h, m = seconds // 86400, seconds % 86400 // 3600, seconds % 3600 // 60
    return f"{d}d {h}h {m:02d}m" if d else f"{h}h {m:02d}m"


def at(seconds_from_now):
    t = dt.datetime.now() + dt.timedelta(seconds=seconds_from_now)
    day = "today" if t.date() == dt.date.today() else t.strftime("%a %d %b")
    return f"{day} {t:%H:%M}"


def synth():
    print(f"{B}{CYAN}Synthetic notes{RESET}  {DIM}(systemd user service noted-synth){RESET}")
    log_path, raw_path = os.path.join(OUT, "synth.log"), os.path.join(OUT, "synth", "raw.jsonl")
    if not os.path.exists(raw_path):
        print(f"  {RED}no output yet{RESET}\n")
        return
    show = dict(line.split("=", 1) for line in
                sh("systemctl", "--user", "show", "noted-synth", "-p", "ActiveState",
                   "-p", "ActiveEnterTimestampMonotonic").split())
    state = show.get("ActiveState", "unknown")
    log = open(log_path).read() if os.path.exists(log_path) else ""
    starts = list(re.finditer(r"(\d+) calls to make, (\d+) done", log))
    calls, notes, backends = 0, 0, {}
    with open(raw_path) as f:
        for line in f:
            r = json.loads(line)
            calls += 1
            notes += len(r["notes"])
            backends[r["backend"]] = backends.get(r["backend"], 0) + 1
    total = int(starts[-1].group(1)) + int(starts[-1].group(2)) if starts else calls
    color = GREEN if state == "active" else RED
    print(f"  state     {color}{state}{RESET}")
    print(f"  calls     {bar(calls / total)}  {calls:,} / {total:,}  ({notes:,} notes)")
    print("  backends  " + ", ".join(f"{k} {v:,}" for k, v in sorted(backends.items(), key=lambda kv: -kv[1])))
    since_start = log[starts[-1].end():] if starts else log
    stopped = sorted(set(re.findall(r"^(\w+): (?:stopped|used)", since_start, re.M)))
    if stopped:
        print(f"  stopped   {YELLOW}{', '.join(stopped)}{RESET}")
    percents = []
    for path in sorted(glob.glob(os.path.expanduser("~/.codex/sessions/*/*/*/*.jsonl")), key=os.path.getmtime)[-20:]:
        percents += re.findall(r'"used_percent":([\d.]+)', open(path, errors="replace").read())
    if percents:
        print(f"  codex     {float(percents[-1]):.0f} % of the weekly limit used")
    mono = int(show.get("ActiveEnterTimestampMonotonic", "0") or 0)
    if state == "active" and starts and mono:
        elapsed = time.clock_gettime(time.CLOCK_MONOTONIC) - mono / 1e6
        rate = (calls - int(starts[-1].group(2))) / max(elapsed, 1)  # calls per second since this start
        if rate > 0:
            left = (total - calls) / rate
            print(f"  speed     {rate * 60:.1f} calls/min, {rate * 300:.1f} notes/min {DIM}(since start {duration(elapsed)} ago){RESET}")
            print(f"  {B}remaining {duration(left)}  →  done {at(left)}{RESET}")
    elif calls >= total:
        print(f"  {GREEN}{B}finished{RESET}  next: python synth.py collect out/synth")
    print()


def kaggle():
    print(f"{B}{CYAN}Kaggle training{RESET}  {DIM}({KERNEL}){RESET}")
    env = dict(os.environ)
    try:
        env["KAGGLE_API_TOKEN"] = json.load(open(os.path.expanduser("~/.kaggle/kaggle.json")))["key"]
    except (OSError, KeyError, ValueError):
        pass
    status = re.search(r'status "(?:KernelWorkerStatus\.)?(\w+)"', sh("kaggle", "kernels", "status", KERNEL, env=env))
    status = status.group(1) if status else "unknown"
    color = {"RUNNING": GREEN, "COMPLETE": GREEN, "QUEUED": YELLOW}.get(status, RED)
    print(f"  state     {color}{status}{RESET}")
    started = None
    for line in sh("kaggle", "kernels", "list", "--mine", "--csv", env=env).splitlines():
        if line.startswith(KERNEL + ","):
            started = dt.datetime.fromisoformat(line.rsplit(",", 2)[1]).replace(tzinfo=dt.timezone.utc)
    if not os.path.exists(JOBS):
        print()
        return
    jobs = json.load(open(JOBS))

    def estimate(job):
        speed = next(v for k, v in TOKENS_PER_S.items() if job["arm"].startswith(k))
        return job["tokens"] / speed + JOB_OVERHEAD_S

    gpus, loads = [[], []], [0.0, 0.0]  # same greedy split as train.py
    for job in sorted(jobs, key=lambda j: -j["tokens"]):
        g = loads.index(min(loads))
        gpus[g].append(job)
        loads[g] += estimate(job)
    finished = {}
    if status in ("RUNNING", "COMPLETE"):
        for line in sh("kaggle", "kernels", "logs", KERNEL, env=env).splitlines():
            m = re.search(r'\{"step".*"name": "[^"]+".*\}', line.replace('\\"', '"'))
            if m:
                r = json.loads(m.group())
                finished[r["name"]] = r
    done = len(finished)
    print(f"  jobs      {bar(done / len(jobs))}  {done} / {len(jobs)} finished")
    if finished:
        best = {}
        for r in finished.values():
            arm = r["name"].rsplit("-", 1)[0]
            if arm not in best or r["heldout_loss"] < best[arm]["heldout_loss"]:
                best[arm] = r
        print("  best lr   " + ", ".join(f"{a} {r['name'].rsplit('-', 1)[1]} ({r['heldout_loss']:.3f})"
                                       for a, r in sorted(best.items())))
    wall = max(loads)
    if status == "COMPLETE":
        print(f"  {GREEN}{B}finished{RESET}  next: kaggle kernels output {KERNEL} -p <dir>")
    elif status == "RUNNING" and started:
        elapsed = (dt.datetime.now(dt.timezone.utc) - started).total_seconds()
        # Once jobs finish, scale the estimate by how long they really took.
        actual = sum(r.get("hours", 0) * 3600 for r in finished.values())
        expected = sum(estimate(j) - JOB_OVERHEAD_S for j in jobs if j["name"] in finished)
        if actual and expected:
            wall *= actual / expected
        left = max(0, wall - elapsed)
        print(f"  elapsed   {duration(elapsed)} of ~{duration(wall)} {DIM}(estimate from token budgets"
              f"{', corrected by finished jobs' if actual else ''}){RESET}")
        print(f"  {B}remaining {duration(left)}  →  done {at(left)}{RESET}")
    elif status == "QUEUED":
        print(f"  {DIM}waiting for a GPU; once running it needs ~{duration(wall)}{RESET}")
    print()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--watch", type=int, metavar="SECONDS", help="refresh every SECONDS")
    args = ap.parse_args()
    while True:
        if args.watch:
            print("\033[2J\033[H", end="")
        print(f"{DIM}{dt.datetime.now():%a %d %b %H:%M:%S}{RESET}\n")
        synth()
        kaggle()
        if not args.watch:
            break
        time.sleep(args.watch)


if __name__ == "__main__":
    assert duration(3700) == "1h 01m" and duration(90000) == "1d 1h 00m"
    main()
