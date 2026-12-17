# Inline autocomplete for Noted: plan

Goal: ghost-text suggestions as you type, like early Copilot but for Markdown notes in English and German. Fully
offline on the CPU, model file ≤ 150 MB, a suggestion within ~100 ms of a pause, trained on Kaggle's free GPUs.
Priorities, in order: final suggestion quality, latency, size. Whether a model already knows fill-in-the-middle
(FIM) counts only through those three.

*Measured* means run on this machine (Ryzen AI 9 365, llama.cpp `5c28615`, CPU only, 4 threads unless noted).

## TL;DR

1. **Start from a general-purpose base model, not the code FIM model.** Language knowledge is what fine-tuning can't
   add cheaply, and the code model has less of it. Its own base model beats it on prose, most of all in German (§2.1).
   The Coder's apparent zero-shot lead was mostly a prompt artifact: once the trailing space is handled, prefix-only
   completion from general models ties with it (§2.3).
2. **Lead candidate: `LiquidAI/LFM2.5-230M-Base` at IQ4_XS (144 MB).** It is the best combined English+German language
   model of the candidates, with by far the best German, and it is also the fastest per character because its
   tokenizer packs German 27–50 % tighter than the others. Its bigger siblings (350M, 1.2B) share its tokenizer, so logit distillation works.
   Challengers: `SmolLM2-135M` (best English, Apache-2.0, weak German) and `Falcon-H1-Tiny-Multilingual-100M`. The
   Coder and its base stay in as controls.
3. **Default to prefix-only completion.** FIM must earn its place. Zero-shot, the suffix helps only when the cursor is
   mid-line (27 % vs 0 %). At the end of a line, where v1 triggers almost all the time, it changes nothing. Prefix-only
   is cheaper to train (the base models already do it), allows distillation from an unmodified teacher, and is ~30 ms
   faster per keystroke. The suffix is still used for free in post-filters (§3).
4. **Decide with a controlled experiment (§5).** Every candidate × {prefix-only, FIM} gets the same documents, the same
   cursor positions, the same character budget and a per-arm learning-rate pick. Then evaluate on a large held-out set,
   split by language and by cursor position. About 2 weeks of Kaggle quota.

## 1. What the feature does (scope of v1)

- **Single-line suggestions:** stop at `\n` or end-of-text, at most 24 tokens.
- **Trigger:** after a 75 ms pause, with no selection, when the caret is at the end of the line or only whitespace and
  closers (`)]*_`$|"`) follow it. Do not trigger right after Backspace, Undo or paste.
- **Tab accepts** (Tab is `Indent` today, `src/editor.rs:140`, so it accepts when a suggestion is visible and indents
  otherwise). Esc dismisses. Typing through a matching character shrinks the suggestion without a model call.
- **Silence is a feature:** say nothing when the line is complete. The eval tracks `silent` and `wrong %` (a visible
  wrong suggestion) for that reason.

## 2. Evidence

### 2.1 How much each base model knows: bits per byte (lower is better)

This measure doesn't depend on the tokenizer and doesn't need FIM, so it is the fairest available proxy for how
far fine-tuning can take each model. The first table uses text that some models probably trained on: SmolLM2 was
trained on FineWeb-Edu, and the Rust book is everywhere. The second uses text written after every model's cutoff:
Hugging Face blog posts from Sept–Dec 2026, and tagesschau.de articles from 7 Dec 2026.

| Q8_0 | EN prose (FineWeb-Edu) | DE prose (FineWeb-2) | EN Markdown (Rust book) | DE Markdown (rustbook-de) |
|---|---|---|---|---|
| Falcon-H1-Tiny-90M-Base | 0.971 | 2.122 | 0.937 | 1.730 |
| Falcon-H1-Tiny-Coder-90M | 1.157 | 2.316 | 0.955 | 1.640 |
| Falcon-H1-Tiny-Multilingual-100M-Base | 1.183 | 1.436 | 1.107 | 1.234 |
| SmolLM2-135M | 0.875 | 1.787 | 0.816 | 1.306 |
| LFM2.5-230M-Base | 0.932 | **1.226** | 0.955 | **0.928** |

| Unseen text | EN Markdown (HF blog) | DE news | size |
|---|---|---|---|
| Falcon-H1-Tiny-90M-Base Q8_0 | 1.297 | 2.017 | 98 MB |
| Falcon-H1-Tiny-Coder-90M Q8_0 | 1.306 | 2.214 | 116 MB |
| Falcon-H1-Tiny-Multilingual-100M-Base Q8_0 | 1.598 | 1.272 | 118 MB |
| SmolLM2-135M Q8_0 | **1.209** | 1.684 | 145 MB |
| LFM2.5-230M-Base Q8_0 | 1.266 | **1.055** | 245 MB |
| LFM2.5-230M-Base Q4_K_M | 1.299 | 1.095 | 153 MB |
| **LFM2.5-230M-Base IQ4_XS** | 1.307 | 1.098 | **144 MB** |
| LFM2.5-230M-Base Q4_0 | 1.325 | 1.119 | 149 MB |

What this says:
- **The code specialization cost the Coder prose ability.** Compared with its own base (same architecture and
  tokenizer), it is 19 % worse on English prose and 9–10 % worse on German. On technical English Markdown, which is
  full of code, the two are level (+0.7 %).
- **German separates the models.** Both English-only Falcons are far behind. LFM2.5 is best, and still best after 4-bit quantization.
- **English: SmolLM2 leads, LFM2.5 is 5–8 % behind.** Weighted 75 % English and 25 % German, LFM2.5 at IQ4_XS
  (1.255) beats SmolLM2 at Q8 (1.328). With mostly-English notes, SmolLM2 would win.
- The 4-bit files were requantized from Q8 without an importance matrix, so this is the worst case: proper
  quantization from F16 with an imatrix loses less.
- SmolLM2 can't shrink below ~140 MB with K-quants: its hidden size, 576, isn't a multiple of 256, so they fall back to Q8.

### 2.2 Speed

| Per keystroke cost | prefill tok/s | generate tok/s | chars/token en / de | ≈ prefill chars/s |
|---|---|---|---|---|
| LFM2.5-230M IQ4_XS | **3341** | 287 | **3.18 / 3.12** | **≈ 10,400** |
| LFM2.5-230M Q4_K_M | 2182 | 298 | 3.18 / 3.12 | ≈ 6,800 |
| Falcon-H1-Tiny-90M Q8_0 | 2181 | 339 | 2.69 / 2.09 | ≈ 5,300 |
| Falcon-H1-Tiny-Multilingual-100M Q8_0 | 2469 | 294 | 2.74 / 2.45 | ≈ 6,400 |
| SmolLM2-135M Q8_0 | 1903 | 311 | 2.92 / 2.25 | ≈ 4,900 |

(Prefill measured at 512 tokens with llama-bench. Characters per token measured on the eval notes, which are Markdown-heavy.)
Generation runs at about 750–900 characters/s for every model, so a 25-character suggestion takes ~30 ms on any of them.

### 2.3 Zero-shot on the hand-written cases, and what the suffix is worth

`eval/cases.jsonl`: 69 cases, 18 German (26 %), 6 whose answer is only in the text *below* the cursor. Results are split
by cursor position: **end of note** (nothing after it), **end of line** (more lines below), **mid-line**.

| Zero-shot | ok % | en | de | end of note (45) | end of line (13) | mid-line (11) | wrong % |
|---|---|---|---|---|---|---|---|
| SmolLM2-135M, prefix only | **43.5** | 51.0 | 22.2 | 55.6 | 30.8 | 9.1 | 53.6 |
| Falcon-Multilingual-100M, prefix only | 40.6 | 39.2 | **44.4** | 46.7 | **53.8** | 0 | 55.1 |
| Falcon-Coder-90M, **FIM with suffix** | 40.6 | 51.0 | 11.1 | 48.9 | 23.1 | **27.3** | 59.4 |
| Falcon-Coder-90M, prefix only | 39.1 | 47.1 | 16.7 | 53.3 | 23.1 | 0 | 58.0 |
| Falcon-90M-Base, prefix only | 37.7 | 41.2 | 27.8 | 51.1 | 23.1 | 0 | 60.9 |
| LFM2.5-230M-Base, prefix only (Q8 and IQ4_XS) | 36.2 | 39.2 | 27.8 | 48.9 | 15.4 | 9.1 | 59.4 |
| Falcon-Coder-90M, FIM, suffix removed | 36.2 | 45.1 | 11.1 | 48.9 | 23.1 | 0 | 63.8 |

All prefix-only rows use `--heal-space`. Without it, a prompt ending in a bare space makes untuned models answer with
digits ("12 March budget"), because the space normally belongs to the next word's token. That artifact alone had put
the general models at 19–26 % and made FIM look decisive.

Conclusions:
- **Zero-shot cannot pick the model.** The spread is 36–44 %, and 69 cases carry about ±6 points of noise. The base
  models simply haven't learned the task (where to stop, when to stay silent). Fine-tuning teaches that to every arm
  equally, while it can't add language knowledge. That is why §2.1 gets more weight than this table.
- **The suffix matters mid-line and nowhere else (zero-shot).** The Coder with vs without the suffix: 27 % vs 0 % mid-line,
  identical at the end of a line. None of the models used information that appears only below the cursor (best: 1 of
  6 "below" cases). Whether fine-tuned FIM learns to use it is what §5 measures.
- **The FIM format itself adds nothing once the space is healed.** The Coder scores 39.1 % as prefix-only completion and
  36.2 % in FIM format with an empty suffix. Its zero-shot "FIM advantage" was the space artifact plus mid-line cases.

### 2.4 Literature: teaching FIM in fine-tuning is expensive

Bavarian et al. 2022, *Efficient Training of Language Models to Fill in the Middle*:
- Pretraining with up to 90 % FIM costs no left-to-right quality (§4.2), so a FIM-trained model loses nothing at
  prefix completion.
- **Fine-tuning FIM into a left-to-right model is "computationally inefficient"** (§1.1, §5). Their XL model was
  pretrained on 100B tokens without FIM and then FIM-fine-tuned on 25B or 50B tokens. Only the most aggressive setting
  (90 % FIM rate, learning rate × 1.0, 50B tokens) caught up with FIM pretraining. Single-line infilling, the
  closest task to ours, showed the smallest gap (Fig. 9).
- Our budget is ~0.3B tokens, so FIM fine-tuning a general base model will be partial. That is acceptable only if
  the suffix matters, and §2.3 says it mostly doesn't where v1 triggers.
- Character-level span selection beats line- and token-level for robustness (Table 2), and context-level FIM beats
  document-level (§4.4). The cutting code below uses both.

## 3. Prefix-only by default, FIM as a measured option

| | Prefix-only | FIM |
|---|---|---|
| What the model must learn | where to stop, silence, partial words: close to what base models already do | a new prompt format plus all of that; per §2.4, slow to learn in fine-tuning |
| Uses the text below the cursor | only in post-filters (below) | yes, if training succeeds |
| Mid-line suggestions | no (and the trigger rule avoids them) | yes |
| Prompt per keystroke, cached | partial word (~3 tokens) | partial word + suffix (~100 tokens for 300 chars) |
| Latency per keystroke, LFM2.5 IQ4_XS (estimate from §2.2) | **~35 ms** | ~65 ms |
| Distillation teacher | any same-tokenizer base, unmodified | the teacher must be FIM-trained first |

The suffix still helps a prefix-only model, at no model cost, in three post-filters:
1. **Overlap trim:** if the suggestion ends with the text right after the caret (`Hello");` before `");`), cut that end off.
2. **No duplicates:** drop a suggestion equal to the start of the next one or two lines (the "below" duplicate cases).
3. **Silence:** the trigger rule never fires mid-line except before closers.

**Rule:** ship prefix-only unless the FIM arm of the winning model beats its prefix-only arm by ≥ 3 points ok % on the
end-of-note and end-of-line cuts of the large held-out set (§6.2) in both languages, or unless mid-line suggestions
turn out to be wanted and FIM's mid-line gain justifies the +30 ms.

## 4. Data

### 4.1 Mix (~1B characters ≈ 300M tokens for the main run, ~40 % German)

Shares are of characters, and every prefix of the training stream keeps them, so Stage A's 60M characters have the
same mix (`data/tokenize_arm.py`, `MIX`). Programmers are the main users (prompts, READMEs), so a third of the mix is
technical writing.

| Source (HF) | Share | Why / filter |
|---|---|---|
| `bigcode/the-stack-dedup` `data/markdown` (gated: accept the terms; already permissive-only) | 22 % | Real READMEs and docs with tables, lists and code fences. Drop changelogs, licenses and the like, files > 100 kB, HTML-heavy files, badge walls, lines > 1,000 characters, and anything not English or German |
| `allenai/WildChat-4.8M`, first user turn (ODC-BY, not gated) | 8 % | **Real prompts people typed** into a chatbot, many about code. English and German only, non-toxic, ≥ 200 characters. German is only ~2 % of it |
| `HuggingFaceFW/fineweb-2` `deu_Latn` | 17 % | German prose |
| `wikimedia/wikipedia` `20231101.de` | 6 % | German reference text, title as `#` heading |
| `HuggingFaceTB/smollm-corpus` `fineweb-edu-dedup` | 10 % | English prose |
| `HuggingFaceTB/smollm-corpus` `cosmopedia-v2` | 5 % | Markdown-structured explanatory text |
| **Synthetic notes** (§4.2), 50 % en / 50 % de, half of them developer genres, seen 2× | 32 % | The actual domain |

All sources: 200–100,000 characters, at least 50 % letters, no line over 5,000 characters, exact duplicates removed
(normalized text). 1 % of the documents, by hash, go to the held-out split (§6.2).
Keep the eval set out of the training data: drop any document that shares a 10-word span with `eval/cases.jsonl`. The held-out set is a separate split by document hash.

### 4.2 Synthetic notes from cheap LLMs

The LLMs write **whole notes**. Code cuts the training examples, so the same notes feed both objectives.

```
Write one {genre} note in {language}, as {persona} would type it into a Markdown notes app for themselves.
Topic: {topic}. Length: about {words} words. Use: {features, e.g. "a task list, a table, a [[wikilink]]"}.
Style: {clean | terse fragments | typos and abbreviations, the way people really write}.
Output only the note's Markdown. No preamble, no closing remark, no surrounding code fence.
```

Seed matrix (`data/synth.py`): half **developer genres** (prompts for coding assistants, LLM system prompts,
AGENTS.md / CLAUDE.md files, READMEs, bug reports, PR descriptions, design docs, ADRs, API references, debugging
notes, postmortems, shell cheat sheets, prompt comparisons, stand-ups, onboarding guides) across 20 technical areas;
German developer notes keep the English technical terms. The other half: ~20 everyday genres (meeting notes, journal, to-do, recipe, study notes, project plan, trip plan, book notes,
README, how-to, budget table, workout log, research notes, brainstorm, email draft, shopping list, changelog,
interview notes, decision log, reading list) × personas × 2–4 features (headings, nested lists, task lists, tables,
code fences, `[[wikilinks]]`, images with `|width`, footnotes, front matter, quotes, callouts, `$math$`) × messiness ×
length × language.

**Generators: the coding-agent CLIs on existing subscriptions, no API keys** (`data/synth.py run`). All four pull
from one queue of note specs, five notes per call to spread each CLI's fixed overhead (Codex spends ~20k input tokens
on its own instructions per call). Tested on 100 notes: all usable, mean 1.5–2.1k characters.

| Backend | Model | Seconds per 5-note call | Limit policy |
|---|---|---|---|
| `claude -p` (Claude subscription) | Claude Haiku 5.5 | 20–32 | no cap; 8 parallel calls, most of the notes |
| `agy -p` (Antigravity) | Gemini 4 Hydrogen (Low) | 18–30 | until its limits stop it: the weekly quota ran out after 315 notes (8 Dec 2026) |
| `codex exec` | GPT-6 Luna, low effort | 37–57 | 16 parallel calls; stops when the weekly limit reaches 50 % (read from its session log). About 0.3 points per 100 calls |
| `opencode run` | DeepSeek V4.1 Flash (free) | 47–129 | until it stops answering; free tiers may log prompts, fine here |

A backend that fails five calls in a row stops; rerunning resumes where it left off. ~1.2 notes/s in total, so 60k
notes take ~14 h. Models sometimes switch language within a multi-note call (10 of 60 in the test), so `collect`
labels each note by detected language, not by its spec.

Drop notes that start with "Here is", contain "As an AI", or are near-duplicates (normalized-line hash).

### 4.3 Cutting examples (tested): same cursor for both objectives

```python
import random, re

MARKER = re.compile(r"^\s*(?:[-*+] \[[ xX]\] |[-*+] |\d+[.)] |#{1,6} |> |\| )?")

def cut(doc, rng):
    """A cursor position and the end of the text to insert there, shaped like what the editor sees."""
    lines = [m for m in re.finditer(r"[^\n]*", doc) if m.group().strip()]
    line = rng.choice(lines)
    start, end, text = line.start(), line.end(), line.group()
    kind = rng.random()
    if kind < 0.50:    # rest of the line, from anywhere in it (mid-word too)
        return start + rng.randrange(len(text)), end
    if kind < 0.70:    # rest of the line, from just after its list/heading/table marker
        return start + MARKER.match(text).end(), end
    if kind < 0.90:    # a few words inside the line: inline code, cells, closing ** and the like
        words = [m.start() for m in re.finditer(r"\S+", text)]
        i = rng.randrange(len(words))
        j = min(len(words), i + rng.randint(1, 6))
        return start + words[i], start + (words[j] if j < len(words) else len(text))
    at = start + rng.randrange(len(text) + 1)  # nothing is missing: learn to stay silent
    return at, at

def example(doc, rng, fim, tokens=("<|fim_pre|>", "<|fim_suf|>", "<|fim_mid|>", "<|endoftext|>"),
            prefix_chars=2000, suffix_chars=300):
    """(context, target): tokenize them separately, so the cursor is a token boundary as in the app."""
    at, middle_end = cut(doc, rng)
    prefix = doc[max(0, at - prefix_chars):at]
    if at > prefix_chars and "\n" in prefix:  # start the context at a line start
        prefix = prefix[prefix.index("\n") + 1:]
    if not fim:  # without a suffix the answer is the rest of the line, ended by its newline
        return prefix, doc[at:].split("\n", 1)[0] + "\n"
    pre, suf, mid, eos = tokens
    suffix = doc[middle_end:middle_end + rng.randint(0, suffix_chars)]
    return f"{pre}{prefix}{suf}{suffix}{mid}", doc[at:middle_end] + eos
```

- Seed the RNG per cut (`random.Random(f"{doc_id}:{pass}:{k}")`). Both objectives then cut at identical cursors, which is
  what makes the comparison controlled. The self-test asserts this.
- `tokens` are LFM2.5's FIM tokens. Falcon-Coder uses `<|prefix|>` `<|suffix|>` `<|middle|>` `<|end_of_text|>` (it only
  knows this prefix-first order). SmolLM2 needs three new tokens.
- **Both objectives:** 25 % of documents are trained on whole (loss on everything), the rest give one cut per 1,500
  characters (1–8; loss on the target only). The plain/cut decision and the cursors are seeded by document id, so P
  and F differ only in the format of the same examples. The cuts teach the cursor boundary, partial words and
  stopping. In prefix-only, "silent" means the target is just `\n`. Targets are capped at 256 tokens. (An earlier
  draft gave F 90 % cuts, following §2.4; one rate for both keeps the comparison clean.)
- **Packing:** rows of 1,024 tokens; a cut example never straddles rows (the row is padded instead), plain documents
  flow across rows. Measured on 5.5M characters: 83 % of row tokens are real for LFM2.5, ~1.1M characters per second.
- Tokenize on Kaggle **CPU** sessions, which use no GPU quota. Store rows as `uint16`: every candidate's ids fit
  (LFM2.5's `vocab_size` is exactly 65,536; SmolLM2 with three added tokens has 49,155).

### 4.4 The pipeline (`data/`), run locally; Kaggle only trains

Kaggle does not hand secrets to kernels pushed through the API (tested 8 Dec 2026: every label fails, even attached),
so nothing on Kaggle needs a token: corpus and tokenizing run locally (`.env` holds `HF_TOKEN` for gated The Stack),
training rows go up as the private Kaggle dataset `fri3dl/noted-autocomplete-rows` (with a `jobs.json`), the kernel
`kaggle/train/train.py` runs the jobs on both T4s, and `kaggle kernels output` brings logs and checkpoints back.
The private HF repo `DjakeDjones/noted-autocomplete` keeps copies of code and corpus, later checkpoints.

```sh
cd data   # outputs in data/out/ (git-ignored)
systemd-run --user --unit=noted-synth ... python3 -u synth.py run out/synth --n 60000     # ~10-14 h, resumable
python synth.py collect out/synth
systemd-run --user --unit=noted-prepare -p EnvironmentFile=../../.env ... python prepare.py out/corpus-web  # ~40 min
python prepare.py out/corpus-notes --chars --notes ~/Documents/lexica/content
python prepare.py out/corpus-synth --chars --synthetic out/synth/synthetic.jsonl
# out/corpus/{train,heldout}/ = symlinks to every part
python tokenize_arm.py out/corpus out/rows/lfm-P/train --model LiquidAI/LFM2.5-230M-Base --objective P --max-chars 60e6
python tokenize_arm.py out/corpus out/rows/lfm-P/heldout ... --split heldout --repeat --max-chars 2e6
kaggle datasets version -p out/rows -r zip -m "..." && kaggle kernels push -p ../kaggle/train
python make_heldout.py out/corpus heldout.jsonl
```

Web corpus as built (8 Dec 2026), characters kept / documents read:

| Source | Characters | Kept | Main drops |
|---|---|---|---|
| md (The Stack) | 230M (13M German) | 65,685 / 143,675 | filter 44,596, not EN/DE 33,394 |
| prompts (WildChat) | 80M (1.6M German) | 31,578 / 89,317 | under 200 characters, duplicates 6,659 |
| fw2-de / wiki-de | 180M / 70M | 99.8 % / 95.7 % | |
| fwedu-en / cosmo-en | 110M / 60M | 99.8 % / 99.9 % | |

`cuts.py` holds the cursor logic both training and evaluation use (`python cuts.py` runs its self-test). LFM2.5's
documents end with `<|endoftext|>` (id 2), not the `<|im_end|>` its tokenizer config names; FIM tokens and end tokens per
model are in `tokenize_arm.py`. SmolLM2 gets three added FIM tokens (ids 49152–49154): the trainer must resize its
embeddings, and `rows/*/tokenizer/` holds the extended tokenizer.

### 4.5 Your own notes (`~/Documents/lexica/content`)

**Decided (8 Dec 2026): train on them.** They are already public (the lexica site), so uploading them exposes nothing new.
241 files, of which 212 pass (24 are under 200 characters, 5 have no detectable language): 0.99M characters, 82 % German,
mostly school and dev notes. For this source only, code-heavy notes are kept (no letter-share filter) and one
function word is enough to detect the language. Values after `key`/`token`/`secret`/`password` that look like tokens are
replaced with `<redacted>` in every source (in the notes it caught two AWS access key IDs, which are not secret on their own).

**20 % are held out** (44 notes, ~88 eval cases): the most honest metric, since it is the user's own writing. The other
80 % go into training at 2 % of the mix, 8 passes with fresh cuts each. Eight passes over a small set can be memorized;
acceptable because the notes are public, but completions may echo them.

## 5. The controlled comparison (the decision)

**Arms:** 5 models × 2 objectives (prefix-only P, FIM F):

| Model | Why it's in | Shipping file |
|---|---|---|
| LFM2.5-230M-Base | lead: best combined language model, fastest per character | IQ4_XS, ≈ 144 MB |
| SmolLM2-135M | best English, Apache-2.0, plain transformer (simplest caching) | Q8_0, 145 MB |
| Falcon-H1-Tiny-Multilingual-100M-Base | small, good German | Q8_0, 118 MB |
| Falcon-H1-Tiny-Coder-90M | control: code FIM pretraining | Q8_0, 116 MB |
| Falcon-H1-Tiny-90M-Base | control: same architecture and tokenizer as the Coder, so Coder vs Base isolates "code FIM pretraining vs general" | Q8_0, 98 MB |

**Identical conditions:**
- the same documents, in the same order, with the same per-document seeds, so P and F see the same cursors (§4.3);
- the same **character** budget, not token budget, since the tokenizers differ by up to 50 % on German; report tokens and GPU-hours alongside;
- the same context window in characters (2000 before, 0–300 after), sequence length 1024 tokens, schedule shape
  (2 % warmup, cosine to 10 %), AdamW (β 0.9/0.95, weight decay 0.1, clip 1.0), and full fine-tuning (no LoRA at these sizes);
- **a per-arm learning rate** from a pilot sweep, {5e-5, 1e-4, 3e-4} × 10M tokens, picked by held-out loss. Models and
  objectives have different optima (FIM fine-tuning prefers higher rates, §2.4), and one shared rate would bias the result;
- the same evaluation (§6), run at F16 to compare learning **and** at the shipping quantization to make the decision.

**Stages and budget** (Kaggle: 2×T4, ~30 GPU-hours/week):
- **Stage 0, done (8 Dec 2026):** one T4, fp16 autocast, sequence 1,024, micro-batch 4, 40 steps on English + German
  web text. All four stable (no non-finite losses, loss falling); Falcon-H1 ran without the Mamba fast path.

  | Model | Tokens/s | Characters/token | Characters/s | Peak GB | Hours per 60M characters |
  |---|---|---|---|---|---|
  | LFM2.5-230M-Base | 6,213 | 4.25 | 26,400 | 11.0 | 0.6 |
  | SmolLM2-135M | 4,411 | 3.51 | 15,500 | 12.7 | 1.1 |
  | Falcon-H1-Tiny-Multilingual-100M | 4,337 | 3.59 | 15,600 | 12.4 | 1.1 |
  | Falcon-H1-Tiny-Coder-90M | 4,638 | 3.20 | 14,800 | 10.6 | 1.1 |

  LFM2.5, the largest model, trains fastest per character: its tokenizer is tightest and it has no Mamba slow path.
  Stage A's ten arms need ~10 T4-hours, ~5 h of wall time with one arm per GPU.
- **Pilot sweep (started 8 Dec 2026), ~5 h on 2×T4:** 30 runs: 10 arms × lr {5e-5, 1e-4, 3e-4}, each on the same
  16M characters (3.2–4.4M tokens; web + notes, the synthetic notes were not done yet), batch 32 × 1,024 tokens,
  held-out loss on target tokens 8× per run. Smoke test (30 steps, both GPUs): no NaNs, LFM2.5 held-out loss
  3.06 → 2.57, ~4,900 tokens/s per T4 (SmolLM2 3,250).

  **Done (9 Dec 2026), all 30 runs** (`data/out/pilot-results/merged.json`). Held-out loss per target token at the end;
  compare along a row only, since tokenizers differ. ∞ = diverged to NaN in fp16.

  | Arm | 5e-5 | 1e-4 | 3e-4 | Picked |
  |---|---|---|---|---|
  | lfm-P | **3.039** | 3.149 | 3.620 | 5e-5 |
  | lfm-F | **3.038** | 3.153 | 3.660 | 5e-5 |
  | smol-P | **2.749** | 2.750 | 2.789 | 5e-5 |
  | smol-F | 2.776 | **2.772** | 2.803 | 1e-4 |
  | fmulti-P | **2.834** | 3.022 | ∞ | 5e-5 |
  | fmulti-F | **2.879** | 3.086 | ∞ | 5e-5 |
  | fcoder-P | 3.122 | **3.106** | 3.156 | 1e-4 |
  | fcoder-F | 3.099 | **3.084** | 3.141 | 1e-4 |
  | fbase-P | **3.012** | 3.193 | 6.677 | 5e-5 |
  | fbase-F | **3.022** | 3.215 | ∞ | 5e-5 |

  Lower rates win, against §2.4's expectation for FIM. For LFM2.5, Falcon-Multi and Falcon-Base the best rate is the
  lowest one tried and the gap to 1e-4 is large, so their optimum may sit below 5e-5. Stage A uses the picked rates;
  a 2e-5 check for those three arms is worth one more pilot round if quota allows. P and F are within 0.05 everywhere
  at this budget, so the pilot does not decide the objective.
- **Stage A, ~15 h:** all 10 arms at ~60M characters each (≈ 20–25M tokens). If quota is short, drop the Falcon-Base arms first.

  **Done (10 Dec 2026):** 12 T4-hours, no non-finite steps, models in `data/out/stagea-results/`, F16 GGUFs in
  `data/out/gguf/`, eval outputs in `data/out/eval-stagea/`. Falcon GGUFs need `add_bos_token: false` in
  `tokenizer_config.json` before conversion: training rows have no BOS, and llama.cpp otherwise adds `>>ABSTRACT<<`.
  Large held-out set (3,000 cases), F16. Judge = Sonnet 5.5 via `eval/judge.py` (it saw what the writer typed; Haiku
  disagreed on 3 of 32 and was wrong all 3 times); accept % is over the 2,690 non-silent cases, with ≤ 1.2 % of
  suggestions left unjudged. (A first pass reported ~3 % accept: judge calls failed during a network outage and the
  report counted missing verdicts as rejections. `judge.py` now reports them as a separate "unjudged" column.)

  | Arm | ok % | wrong % | saved % | silent ok % | **judge accept %** | accept en / de | accept mid-line | hand set ok % |
  |---|---|---|---|---|---|---|---|---|
  | fcoder-F | **15.2** | **77.3** | 12.3 | 76.1 | **13.7** | **15.3** / **12.0** | **12.1** | **49.3** |
  | lfm-P | 11.3 | 86.2 | **12.8** | 48.7 | **13.0** | 14.3 / 11.7 | 3.2 | 44.9 |
  | smol-P | 14.4 | 81.7 | 10.9 | **89.0** | 10.8 | 13.8 / 7.8 | 3.5 | 39.1 |
  | fcoder-P | 14.5 | 82.9 | 10.6 | 84.8 | 10.3 | 11.2 / 9.5 | 2.2 | 40.6 |
  | fmulti-P | 14.3 | 82.9 | 10.4 | 84.5 | 9.9 | 9.6 / 10.2 | 1.9 | 31.9 |
  | fbase-P | 14.1 | 82.9 | 10.0 | 83.5 | 9.8 | 10.2 / 9.4 | 2.2 | 30.4 |
  | lfm-F | 7.1 | 52.3 | 3.0 | 54.2 | 4.1 | 5.0 / 3.1 | 4.3 | 27.5 |
  | fbase-F | 5.6 | 49.1 | 2.1 | 42.6 | 2.6 | 3.5 / 1.7 | 1.9 | 8.7 |
  | fmulti-F | 5.7 | 53.2 | 2.0 | 46.5 | 2.5 | 3.4 / 1.6 | 1.6 | 13.0 |
  | smol-F | 9.0 | 29.1 | 1.9 | 79.0 | 2.3 | 3.6 / 1.0 | 1.9 | 13.0 |

  Findings:
  - **FIM fails except where it was pretrained.** The four arms with new or unpracticed FIM tokens learned to stay
    silent: they return nothing for 45–70 % of non-silent cases (checked in transformers too, so not a GGUF bug).
    Falcon-Coder, pretrained on its FIM format, is the only working FIM arm. Part of the cause is ours: FIM rows drew
    the suffix length from 0–300 characters, so an empty suffix (typing at the end of a note, the commonest case in
    the app) appeared in ~0.3 % of training rows.
  - **Falcon-Coder FIM and LFM2.5 prefix-only tie at the top** (13.7 vs 13.0 % accept, within noise). The Coder's lead
    comes from mid-line cuts (12.1 vs 3.2 %), which the v1 trigger avoids. Where v1 triggers, LFM2.5-P is level or
    ahead: end of note 14.1 vs 12.0 %, end of line 15.1 vs 16.3 %. Against its own prefix-only arm, the Coder's FIM
    gains only 0.7 points ok %, short of the ≥ 3 points in §3. By the §3 rule **prefix-only ships**. FIM comes back only
    if mid-line suggestions are wanted later.
  - **LFM2.5-P leads the prefix-only arms** (13.0 vs 10.8 % for SmolLM2-P), mostly in German (11.7 vs 7.8 %). It also
    has the best saved %. SmolLM2 stays silent far more reliably (89 vs 49 %), so the acceptance filter (§7) has to
    close that gap for LFM2.5.
  - **Absolute quality is far below the gates.** About 83 % of shown suggestions are rejected. Fine-tuning taught the
    form (hand set: LFM2.5 36.2 → 44.9 %), but 60M characters do not make a 100–230M model predict web prose. The
    acceptance filter (§7) and more data (Stage B) are both required, not optional.
- **Stage B, ~12 h:** the best 1–2 arms to the full ~1B characters (~300M tokens), with distillation (§7) if the gates are not met.
  *Started 12 Dec 2026:* lfm-P only, at lr 2e-5 and 5e-5, one per T4 (`data/out/rows-stageb`, Kaggle dataset
  `fri3dl/noted-autocomplete-rows-b`). 750M characters, not 1B: the synthetic notes (122M characters, seen twice) run
  out at ~760M, and past that point the mix would drift to web text only. That is 185,362 rows, 190M tokens
  (57M target tokens), ~8 h per T4 at Stage A's 6,600 tokens/s. `max_hours` 11 saves the model before Kaggle's 12 h limit.
  *Result (14 Dec 2026):* both runs finished all 5,792 steps. IQ4_XS on the 3,000 held-out cases
  (`data/out/eval-stageb`):

  | | held-out loss | exact % | saved % (de / en) | silent cases kept silent | judged good, same 500 cases |
  |---|---|---|---|---|---|
  | Stage A, 5e-5 | 2.999 | 10.9 | 11.6 (10.7 / 12.6) | 50 % | 84 |
  | Stage B, 2e-5 | **2.816** | 11.9 | 16.1 (14.0 / 18.2) | 40 % | – |
  | **Stage B, 5e-5 (shipped)** | 2.851 | **12.9** | **17.2** (16.0 / 18.5) | 39 % | 83 |

  The lower loss of 2e-5 didn't carry over to the task, so 5e-5 ships. Judged quality before filtering is unchanged
  (Sonnet, 500 sampled cases, 11 calls); the gain is in calibration: the filter separates good from bad far better
  (§7), so at the same wrong % it shows half again as many good suggestions. Both B models speak more on cases that
  should stay silent; the filter absorbs most of it.

- **Stage C, DPO on the judge's verdicts (14 Dec 2026), not shipped.** `data/make_pairs.py` turns the cached Sonnet
  verdicts into 2,162 pairs from the even-crc32 half of the held-out documents: an accepted suggestion against a
  rejected one for the same case, and for silent cases stopping at once against a suggestion. `kaggle/dpo/dpo.py`
  (kernel fri3dl/noted-autocomplete-stage-c, about an hour on 2×T4) trains Stage B 5e-5 for 2 epochs, β 0.1, at two
  learning rates; on held-back pairs it then prefers the accepted suggestion 76 % of the time. Measured on the odd half
  it never saw (`data/out/eval-stagec`, 1,476 cases; 246 of the judged sample, 4 more Sonnet calls):

  | | exact % | saved % | silent kept silent | judged good of 246 | hand cases ok % | mean length |
  |---|---|---|---|---|---|---|
  | Stage B 5e-5 | 9.3 | 16.7 | 40 % | 38 | 39.1 | 48 chars |
  | **C, 1e-6** | **10.4** | **17.0** | 66 % | **45** | 37.7 | 31 chars |
  | C, 3e-6 | 10.1 | 16.3 | **92 %** | – | 31.9 | 23 chars |

  Unfiltered, C 1e-6 is better: a sixth more good suggestions and far fewer where nothing belongs. But after each
  model's own cross-validated filter, on those 246 cases plus 154 silent ones, they tie: at 0.2, 7.2 good and 11.0
  wrong per 100 for C against 7.0 and 8.0 for B (±1.5). The filter already removed what DPO teaches, and DPO makes
  suggestions shorter (3e-6 most), so it isn't worth a new download. Worth retrying once `feedback.jsonl` (§7) gives
  real presses to train on.

**Decision:** maximize judged acceptance on the large held-out set (§6), with ties broken by wrong %. Constraints:
file ≤ 150 MB and p95 ≤ 100 ms per keystroke on this CPU. Then apply the FIM rule in §3 to the winning model.

**Expectation, to be tested, not assumed:** LFM2.5-230M-Base with prefix-only wins overall and in German, SmolLM2 wins
English-only, and FIM's gains stay concentrated mid-line.

## 6. Evaluation

### 6.1 The hand-written set (this folder)

69 cases in `eval/cases.jsonl` (source: `eval/make_cases.py`), of which 18 are German: prose, lists, tasks, tables, headings, code, links, syntax
closers, math, front matter, silent spots, knowledge, and answer-below cases. Each has `expected`, optional
`accept` alternatives, and/or a `regex` that checks the *form* of open-ended answers.

```sh
llama-server -m model.gguf --port 8080 -t 4 -c 2048
python eval/run_eval.py --template '{prefix}'                                    # prefix-only, fine-tuned
python eval/run_eval.py --template '{prefix}' --heal-space                       # prefix-only, untuned base model
python eval/run_eval.py --template '<|fim_pre|>{prefix}<|fim_suf|>{suffix}<|fim_mid|>' --out results.jsonl
python eval/run_eval.py --selftest
```

It reports ok %, wrong % and saved % (the share of the answer typed, cut at the last matching word boundary) per
category, per language and per cursor position, plus p50/p95 latency. With ±6 points of noise it is for spotting failure modes, not for close calls.

### 6.2 The large held-out set (the one decisions use)

`data/make_heldout.py` makes 3,000 cases (1,500 German), at most two per held-out document, with sources taking
turns so notes and prompts are not crowded out. Each case is shaped like the app's trigger (`heldout_case()` in
`data/cuts.py`): **line** (75 %): cursor inside a line, the rest of it (≤ 80 characters) expected, half at the end of
the note and half with the following lines as suffix; **silent** (10 %): end of a line that closes a block, nothing
expected; **mid** (15 %): a few words missing inside a line. Same JSONL format as `eval/cases.jsonl`, so
`run_eval.py` runs it unchanged. The position split matters most for the FIM decision.

### 6.3 LLM judge

`eval/judge.py` passes `--out` results to Sonnet 5.5 through `claude -p`, 40 suggestions per call, and caches the verdicts
(*"Would a typical writer press Tab to accept it as-is? Answer yes or no."*). Haiku was wrong where the two disagreed.
Check it against 100 suggestions you label yourself. *Cost:* judging all 14 Stage A result files (~23k suggestions)
drained the subscription limits too fast. Judge only the 1–2 leading arms on a ~500-case sample, or move bulk
judging to agy.

### 6.4 Gates

| | Best zero-shot *(measured)* | Ship target |
|---|---|---|
| ok %, hand set | 43.5 (SmolLM2) | ≥ 60 |
| ok %, German | 44.4 (Falcon-Multilingual) | ≥ 50 |
| silent ok % | 62.5 (Falcon-Multilingual) | ≥ 75 |
| wrong % (after the acceptance filter, §7) | 53.6 | ≤ 20 |
| p95 per keystroke, 4 threads, real cache path | — | ≤ 100 ms |
| file size | — | ≤ 150 MB |

## 7. Training details after the decision

- **Main run:** the winning arm, ~300M tokens, with the per-arm learning rate scaled to the longer schedule.
  Evaluate every ~500 steps (held-out loss en/de, the 69 cases) and keep the best checkpoint by large-set ok %.
- **Logit distillation** (only if the gates are missed). *Measured:* LFM2.5-350M-Base and LFM2.5-1.2B-Base share
  LFM2.5-230M-Base's vocabulary and special-token ids; SmolLM2-360M and 1.7B share SmolLM2-135M's. For prefix-only,
  the **unmodified** 1.2B / 1.7B base model is already a good teacher: run it in fp16 on T4 #1 and the student on T4 #2, with
  loss = 0.5·CE + 0.5·KL(teacher‖student) on target tokens (top-32 logits are enough). For FIM, the teacher would first
  need FIM training, which is one more cost on the FIM side. First check the teacher's bits per byte on the §2.1 texts.
- **Sequence-level distillation** happens anyway, through the synthetic notes.
- **Acceptance filter** (no retraining). Run the model on 20k held-out cuts. Record features (mean and minimum token
  log-probability, length, line type, language, the character before the cursor) and labels (exact match or the
  judge), then fit a logistic regression. That is ~20 numbers in Rust, and its threshold trades suggestion rate
  against wrong %. Early Copilot shipped the same idea. Try DPO on judged pairs only if this isn't enough.

  *Measured (12 Dec 2026)*, Stage A lfm-P IQ4_XS on the 3,000 held-out cases (`eval/filter.py`, labels from the cached
  Sonnet verdicts, 2,606 judged suggestions, 5-fold cross-validation by document). Only four numbers are needed: mean,
  minimum and first token log-probability, and the token count. Line type and the character before the caret added
  nothing (AUC 0.805 with them, 0.807 without). The minimum log-probability carries most of the weight.

  | Threshold | Shown, % of cases | Accepted, % of shown | Wrong, % of cases | Accepted per 100 cases |
  |---|---|---|---|---|
  | none | 86.9 | 15.6 | 73.3 | 13.5 |
  | 0.15 | 26.8 | 35.9 | 17.2 | 9.6 |
  | **0.2 (shipped)** | 20.5 | 42.9 | 11.7 | 8.8 |
  | 0.3 | 13.7 | 52.9 | 6.5 | 7.3 |
  | 0.5 | 7.4 | 70.3 | 2.2 | 5.2 |

  At 0.2 the wrong-% gate (≤ 20) is met with two thirds of the good suggestions kept. `confident()` in
  `src/complete.rs` holds the weights.

  *Refit for Stage B (14 Dec 2026)* on 492 judged suggestions of lfm-P-B-5e-05 (500 sampled cases): cross-validated AUC
  0.883 (Stage A: 0.807), the minimum log-probability still carries the weight.

  | Threshold | Shown, % of cases | Accepted, % of shown | Wrong, % of cases | Accepted per 100 cases |
  |---|---|---|---|---|
  | none | 98.4 | 16.9 | 81.8 | 16.6 |
  | 0.1 ("often") | 39.6 | 37.4 | 24.8 | 14.8 |
  | **0.2 ("sometimes", default)** | 26.0 | 50.8 | 12.8 | 13.2 |
  | 0.4 ("rarely") | 14.4 | 63.9 | 5.2 | 9.2 |

  At the default, 13.2 good suggestions per 100 pauses instead of Stage A's 8.8, at about the same wrong % (12.8 vs
  11.7). With 500 cases these are about ±2 points; the threshold is a setting since 13 Dec.

  *Tried and dropped (14 Dec 2026)*, on the same 500 cases. `run_eval.py --probs` now records each token and the best
  other token's log-probability; 506 trimmed suggestions were judged (13 Sonnet calls). Good suggestions per 100 cases,
  and characters they type per case, at the threshold where wrong ones stay at most 5 / 10 / 13 per 100:

  | Variant | AUC | Good at ≤5 | Good at ≤10 | Good at ≤13 (chars) |
  |---|---|---|---|---|
  | Shipped filter | 0.883 | 9.0 | 12.8 | 13.2 (1.3) |
  | + margin to the runner-up token | 0.884 | 9.2 | 12.4 | 13.6 (1.4) |
  | + where the caret is (line start, after `.`, list, heading, mid-word) | 0.879 | 9.2 | 11.2 | 12.0 (1.0) |
  | Cut before the first token under −3 | 0.893 | 10.4 | 13.4 | 14.0 (1.3) |
  | Cut before the first token less than 1.0 ahead of the runner-up | 0.756 | 13.6 | 17.4 | 19.4 (1.0) |

  The extra clues add nothing; the minimum log-probability already says it. Cutting gives more good suggestions, but
  shorter ones, so no more typed characters, and Ctrl+Right already takes the right start of a long one. The −3 cut
  is within the ±2 points of noise. None shipped.

  Suggesting mid-line, prefix-only, cut where the model's line reaches the first word after the caret: of 372
  held-out mid-line cases, 57 gave a suggestion and 12 of those were exactly right, before any filter. At ~20 % right it
  would show far more wrong than right; it needs the suffix (FIM), so not built.

  *Learning from your presses (14 Dec 2026):* while the "Learn from what I take" setting is on (the default), each
  shown suggestion goes to `feedback.jsonl` beside the model: the text the model read, the suggestion, its four filter
  numbers and whether it was taken (Tab, Ctrl+Right, typed out) or dropped; the text is there to train a later model
  on. Off, nothing is kept and the shipped weights are used. When the model loads,
  `refit()` fits the filter to them, pulled towards the shipped weights by a prior worth about a hundred presses, so it
  adapts after a few weeks and not to a handful. Only shown suggestions are logged, so it learns where the threshold
  lets it see.

## 8. Quantization

- Convert with `convert_hf_to_gguf.py` (FalconH1, LFM2 and Llama are supported; *measured* for LFM2.5), then
  `llama-imatrix` on ~200k tokens of held-out English and German notes, then quantize **from F16**.
- **LFM2.5-230M:** compare IQ4_XS (144 MB) and Q4_0 (149 MB) against Q8 on the large set. Q4_K_M (153 MB) is 3 MB over. On unseen text, without an
  imatrix, IQ4_XS costs +3.2 % bits per byte (en) and +4.1 % (de) versus Q8 (§2.1). Quantization-aware fine-tuning (the
  last ~10 % of steps with fake-quant, or LiquidAI's QAD-style distillation from the F16 checkpoint) is the fallback
  if 4-bit costs more than 1 point of ok %.
  *Measured on Stage A lfm-P (11 Dec 2026)*, imatrix from 497 chunks of train-split notes, 3,000 held-out cases:

  | | size | ok % | saved % | judge accept % | hand set ok % |
  |---|---|---|---|---|---|
  | F16 | 462 MB | 11.3 | 12.8 | 13.0 | 44.9 |
  | Q8_0 | 247 MB | 11.1 | 12.8 | 13.0 | 44.9 |
  | Q4_0 | 149 MB | 11.0 | 12.2 | 13.2 | 44.9 |
  | IQ4_XS | 144 MB | 10.9 | 11.6 | 15.1 | 43.5 |

  Both 4-bit files are within 1 point of F16 on ok %, so quantization-aware fine-tuning is not needed. The judge
  scoring IQ4_XS higher than F16 is noise. The hand-set gap is one case of 69. IQ4_XS stays the default, with Q4_0 as
  a fallback if the saved-% loss grows after Stage B. The eval's latency (p50 240–380 ms) is the cold path, because
  `run_eval.py` sends `cache_prompt: false`. The per-keystroke gate is measured on the cache path in §9 instead.
- **SmolLM2-135M:** Q8_0 only (145 MB). Q4_0 works (block size 32) but is a large step down at this size.
  *Measured:* Stage A smol-P at Q8_0 matches F16 (ok 14.6 vs 14.4 %, judge accept 11.2 vs 10.8 %).
- **Falcon models:** Q8_0. They fit comfortably.

## 9. Inference in Noted

- **Engine:** the `llama-cpp-2` crate, version 0.1.161 (builds llama.cpp, needs cmake). The Cactus library in
  `build.rs` only exposes captioning. *Measured:* Cactus (static, libc++) and llama-cpp-2 (libstdc++) link into one
  release binary with Noted's link flags and run side by side. The test program was in `autocomplete/linktest/` (removed after the test).
- **Model file:** `src/complete.rs` modeled on `src/caption.rs` (pinned revision, known size, download progress, a
  settings toggle that downloads on first enable).
- **Cache path (prefix-only):** keep the state for the note up to the last word boundary before the caret. Per keystroke, copy
  it (`copy_kv_cache_seq(0, 1)`), feed the partial word and generate. When the caret passes a word boundary, extend
  seq 0. An edit above that boundary rebuilds it in the background. *Measured* on 2,000-character notes, 4 threads,
  12 generated tokens:

  | | per keystroke p50 (max) | full rebuild |
  |---|---|---|
  | LFM2.5-230M IQ4_XS, German / English | **54 / 52 ms** (61 / 57) | 348 / 356 ms |
  | SmolLM2-135M Q8_0, German / English | 110 / 68 ms (138 / 73) | 481 / 353 ms |

  The copied state of the hybrid LFM2.5 model reproduces the from-scratch output token for token (21 of 21 rounds,
  both languages). Decoding a prompt in one batch rather than two can round differently and flip a near-tie in greedy
  decoding, so compare outputs only between identically split decodes.
- **Token healing:** fine-tuning on character-level cuts makes the model robust to prompts that end mid-word or after
  a space. Keep the eval's space healing as a fallback if a fine-tuned model still shows the digit artifact.
- **Post-filters:** the three suffix filters in §3, plus: drop empty suggestions, suggestions that contain special
  tokens, or ones the acceptance filter rejects.
- **Ghost text:** paint it after the caret in the theme's muted color. Tab accepts it as one undo step. Use 4 threads, one request at a time, and
  cancel when the text changes (the token loop checks an edit counter).

- **Built (12 Dec 2026)**, with the Stage A lfm-P IQ4_XS model until Stage B is done: `src/complete.rs` (download
  pinned like captions; one background thread; seq 0 holds the stable part and only grows; a newer keystroke cancels
  between tokens), the "Suggest how lines go on" setting, grey text laid out after the line's end so it wraps with it,
  Tab accepts as one undo step, Esc dismisses, typing through shrinks it. The prompt starts at a line 2,000–3,000 bytes
  back and moves in 1,024-byte steps, so the cached state stays valid while typing. Filters: the acceptance filter
  (§7), blank suggestions, special tokens, and the duplicate-below filter (§3). *Measured:* 62 ms for a request on a
  short note without cache, 312 ms for the first one (model load). *Not yet:* triggering before closers (only at the
  very end of a line) and the overlap trim (needs text after the caret).
- **Space healing, added 13 Dec 2026.** The fine-tuned model still answers badly after a bare space: held-out cases
  ending in one were shown 11 % of the time against 20 % mid-word, 28 % of those judged good against 36 %.
  `complete.rs` now leaves the space out and restricts the first token to ones starting with a space, with its
  log-probability taken among those. On the 700 such cases: shown 10.6 % → 15.9 %, exact among shown 12.2 % → 14.4 %,
  characters saved per case 0.031 → 0.055 (no new judge calls; the filter is unchanged).

## 10. Timeline and budget

| Week | Work | Cost |
|---|---|---|
| 1 | Data pipeline, synthetic notes via the CLIs, held-out set, `complete.rs` link test, `seq_cp` check for LFM2 | subscriptions only |
| 2 | Stage 0, pilot sweep, Stage A (10 arms) | Kaggle quota |
| 3 | Stage B on the winner (+ distillation if needed), quantization, acceptance filter | Kaggle quota, < $1 judge |
| 4 | Noted integration: cache path, ghost text, Tab, post-filters | — |

## 11. Risks and open questions

- **Decided (7 Dec 2026):** the LFM license is acceptable, and English and German matter equally. So LFM2.5-230M-Base
  is the lead, and the large held-out set and the gates weigh both languages 50/50.
- **4-bit quality** for LFM2.5 is measured on bits per byte only. Confirm it on the large set after fine-tuning (§8).
- **Done (7 Dec 2026):** linking next to Cactus, and the state copy for LFM2.5 (§9). Both work.
- **The zero-shot and bits-per-byte numbers are proxies.** Only §5 settles the questions, which is why it is the center of this plan.

## Sources

- FIM: [Bavarian et al. 2022](https://arxiv.org/abs/2207.14255) (§1.1, §4.2, §4.4–4.5, §5 and Fig. 9 read directly)
- Models: [LFM2.5-230M-Base](https://huggingface.co/LiquidAI/LFM2.5-230M-Base) · [LFM2.5 blog](https://liquid.ai/blog/lfm2-5-230m) ·
  [VentureBeat on the LFM license](https://venturebeat.com/technology/liquid-ais-smallest-model-yet-lfm2-5-230m-beats-models-4x-its-size-at-data-extraction-can-run-anywhere) ·
  [SmolLM2-135M](https://huggingface.co/HuggingFaceTB/SmolLM2-135M) ·
  [Falcon-H1-Tiny-Coder-90M](https://huggingface.co/tiiuae/Falcon-H1-Tiny-Coder-90M) ·
  [Falcon-H1-Tiny-Multilingual-100M-Base](https://huggingface.co/tiiuae/Falcon-H1-Tiny-Multilingual-100M-Base) ·
  [TII: Tiny models](https://tii.ae/ar/node/4152) · [Gemma 3 270M](https://developers.googleblog.com/en/introducing-gemma-3-270m/) ·
  [Laghu](https://huggingface.co/udgamlabs/Laghu) · [Olmicro-275M](https://huggingface.co/allenai/olmicro-275m-base)
- Eval text: [FineWeb-Edu](https://huggingface.co/datasets/HuggingFaceFW/fineweb-edu) · [FineWeb-2](https://huggingface.co/datasets/HuggingFaceFW/fineweb-2) ·
  [Rust book](https://github.com/rust-lang/book) · [rustbook-de](https://github.com/rust-lang-de/rustbook-de) ·
  [Hugging Face blog](https://github.com/huggingface/blog) · tagesschau.de API
- Data: [The Stack dedup](https://huggingface.co/datasets/bigcode/the-stack-dedup) ·
  [SmolLM corpus](https://huggingface.co/datasets/HuggingFaceTB/smollm-corpus) · [Wikipedia](https://huggingface.co/datasets/wikimedia/wikipedia)
- LLM pricing: [GPT-6 Luna](https://openrouter.ai/openai/gpt-6-luna) ·
  [Gemini 4 Hydrogen](https://pricepertoken.com/pricing-page/model/google-gemini-4-hydrogen) · [OpenCode Zen](https://opencode.ai/docs/zen) ·
  Claude Haiku 5.5: Anthropic's model table (Batch API 50 % off)
- Kaggle: [quota overview](https://aicreditmart.com/ai-credits-providers/kaggle-free-gpu-tpu-30-hours-week-access-guide-2026/)
