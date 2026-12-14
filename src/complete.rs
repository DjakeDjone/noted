//! Suggests how the line goes on, as grey text after the caret (autocomplete/PLAN.md): a 230M-parameter model
//! fine-tuned on notes, 144 MB, run on this computer by llama.cpp on one background thread.

use futures::{
    FutureExt,
    channel::oneshot,
    future::Shared,
};
use gpui::{App, Global, Task};
use llama_cpp_2::{
    LogOptions,
    context::{LlamaContext, params::LlamaContextParams},
    llama_backend::LlamaBackend,
    llama_batch::LlamaBatch,
    model::{LlamaModel, params::LlamaModelParams},
    send_logs_to_tracing,
    token::LlamaToken,
};
use std::{
    fs,
    num::NonZeroU32,
    path::PathBuf,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
        mpsc,
    },
};

/// The commit of https://huggingface.co/DjakeDjones/noted-autocomplete-model the code below was written for.
const REVISION: &str = "17d64792bbab29d9f6840e34c05b567b9082e08d";
const FILE: &str = "noted-autocomplete-iq4_xs.gguf";
pub const SIZE: &str = "144 MB";
const BYTES: u64 = 144_001_440;
const CONTEXT: u32 = 2048;
const MAX_TOKENS: usize = 24;
const THREADS: i32 = 4;

fn folder() -> PathBuf {
    crate::notes::drafts_folder().with_file_name("autocomplete")
}

pub fn downloaded() -> bool {
    folder().join(FILE).exists()
}

pub type Download = Shared<Task<Result<(), String>>>;
struct Downloading(Download);
impl Global for Downloading {}

/// The model download: done at once if the model is here, else the one running, else a new one.
pub fn download(cx: &mut App) -> Download {
    if downloaded() {
        return Task::ready(Ok(())).shared();
    }
    if let Some(Downloading(task)) = cx.try_global::<Downloading>()
        && !matches!(task.peek(), Some(Err(_)))
    {
        return task.clone();
    }
    let url = format!("https://huggingface.co/DjakeDjones/noted-autocomplete-model/resolve/{REVISION}/{FILE}");
    let task = cx
        .background_executor()
        .spawn(async move { crate::caption::fetch(&folder(), FILE, &url).map_err(|error| error.to_string()) })
        .shared();
    cx.set_global(Downloading(task.clone()));
    task
}

/// How far the running download is, from 0 to 1.
pub fn progress(cx: &App) -> Option<f32> {
    cx.try_global::<Downloading>().filter(|Downloading(task)| task.peek().is_none())?;
    let bytes = fs::metadata(folder().join(format!("{FILE}.part"))).map_or(0, |metadata| metadata.len());
    Some((bytes as f32 / BYTES as f32).min(1.))
}

struct Job {
    stable: String,
    partial: String,
    /// The current line up to the caret, and the two lines after it, for the duplicate filter.
    line: String,
    below: Vec<String>,
    id: u64,
    reply: oneshot::Sender<Option<String>>,
}

/// The newest request; the thread drops any other.
static LATEST: AtomicU64 = AtomicU64::new(0);

/// A suggestion for the caret at the end of `before`, the note up to the caret; `after` is the rest. Resolves to
/// `None` when the model has nothing good, or when a newer request or `cancel` replaced it.
pub fn suggest(before: &str, after: &str) -> oneshot::Receiver<Option<String>> {
    let (stable, partial) = prompt(before);
    let (reply, answer) = oneshot::channel();
    // A failed send drops `reply`, so the answer resolves at once.
    jobs().send(Job {
        stable: stable.into(),
        partial: partial.into(),
        line: before.rsplit('\n').next().unwrap_or_default().into(),
        below: after.lines().skip(1).take(2).map(Into::into).collect(),
        id: LATEST.fetch_add(1, Relaxed) + 1,
        reply,
    })
    .ok();
    answer
}

/// Loads the model in the background, so the first suggestion doesn't wait for it.
pub fn warm() {
    jobs();
}

fn jobs() -> &'static mpsc::Sender<Job> {
    static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    JOBS.get_or_init(|| {
        let (jobs, inbox) = mpsc::channel();
        std::thread::Builder::new().name("autocomplete".into()).spawn(move || run(inbox)).ok();
        jobs
    })
}

/// Stops the running request, if any.
pub fn cancel() {
    LATEST.fetch_add(1, Relaxed);
}

/// What the model reads: the note from a line start 2,000 to 3,000 bytes back, split before the caret's word. The
/// start moves in 1,024-byte steps and the first part only grows while typing, so the thread can keep its state.
fn prompt(before: &str) -> (&str, &str) {
    let floor = before.len().saturating_sub(2000) / 1024 * 1024;
    let start = match before.as_bytes()[floor..].iter().take(1024).position(|&byte| byte == b'\n') {
        _ if floor == 0 => 0,
        Some(newline) => floor + newline + 1,
        None => (floor..before.len()).find(|&ix| before.is_char_boundary(ix)).unwrap_or(before.len()),
    };
    let text = &before[start..];
    let split = text.rfind(char::is_whitespace).unwrap_or(0);
    text.split_at(split)
}

/// The suggestion to show, if any: no blank ones, none that repeat a line just below.
fn keep(text: &str, line: &str, below: &[String]) -> Option<String> {
    let text = text.trim_end();
    let whole = format!("{line}{text}");
    let repeats = below.iter().any(|next| next.trim().starts_with(whole.trim()));
    (!text.trim().is_empty() && !repeats).then(|| text.to_string())
}

/// The acceptance filter (PLAN.md §7): a logistic regression on the generated tokens' log-probabilities, fitted by
/// autocomplete/eval/filter.py on 492 judged held-out suggestions of the Stage B model. At the default 0.2 it shows a
/// quarter of them, 51 % good (from 17 %), and keeps four fifths of the good ones; the threshold is a setting.
fn confident(logprobs: &[f32], threshold: f32) -> bool {
    let Some(&first) = logprobs.first() else { return false };
    let n = logprobs.len() as f32;
    let mean = logprobs.iter().sum::<f32>() / n;
    let min = logprobs.iter().copied().fold(0., f32::min);
    let z = 1.465087 - 0.060208 * mean + 1.453136 * min + 0.343088 * first - 0.027941 * n;
    1. / (1. + (-z).exp()) >= threshold
}

fn run(inbox: mpsc::Receiver<Job>) {
    send_logs_to_tracing(LogOptions::default().with_logs_enabled(false));
    // Returning drops `inbox`, so every request resolves to nothing.
    let Ok(backend) = LlamaBackend::init() else { return };
    let model = match LlamaModel::load_from_file(&backend, folder().join(FILE), &LlamaModelParams::default()) {
        Ok(model) => model,
        Err(error) => return eprintln!("can't load the autocomplete model: {error}"),
    };
    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(CONTEXT))
        .with_n_batch(CONTEXT)
        .with_n_seq_max(2)
        .with_n_threads(THREADS)
        .with_n_threads_batch(THREADS);
    let ctx = match model.new_context(&backend, params) {
        Ok(ctx) => ctx,
        Err(error) => return eprintln!("can't start the autocomplete model: {error}"),
    };
    let vocab = model.vocab();
    let spaced = (0..vocab.n_tokens()).map(|token| vocab.token_to_piece(LlamaToken(token), false, None).first() == Some(&b' '));
    let spaced = spaced.collect();
    let mut engine = Engine { model: &model, ctx, batch: LlamaBatch::new(CONTEXT as usize, 2), cached: Vec::new(), spaced };
    while let Ok(mut job) = inbox.recv() {
        while let Ok(newer) = inbox.try_recv() {
            job = newer;
        }
        let shown = engine.complete(&job).and_then(|text| keep(&text, &job.line, &job.below));
        job.reply.send(shown).ok();
    }
}

struct Engine<'a> {
    model: &'a LlamaModel,
    ctx: LlamaContext<'a>,
    batch: LlamaBatch<'a>,
    /// The tokens held in seq 0: the stable part of the last request but its last token.
    cached: Vec<LlamaToken>,
    /// Which tokens start with a space.
    spaced: Vec<bool>,
}

impl Engine<'_> {
    /// Greedy decoding up to the end of the line. Seq 0 holds the stable part (PLAN.md §9): each request copies it
    /// to seq 1 and decodes only what is new there, the partial word and a few tokens, about 50 ms.
    fn complete(&mut self, job: &Job) -> Option<String> {
        let vocab = self.model.vocab();
        let stable = vocab.tokenize(job.stable.as_bytes(), true, false);
        // After a space the model would read a lone space token, rare in training since words carry their space
        // (" the"): leave it out and start with a token that brings one. On held-out cases ending in a space this
        // shows 16 % instead of 11 % and saves 1.8x the characters.
        let heal = job.partial == " ";
        let partial = if heal { Vec::new() } else { vocab.tokenize(job.partial.as_bytes(), false, false) };
        // Seq 0 leaves out the last stable token, so every request decodes something and has fresh logits.
        let keep = stable.len().saturating_sub(1);
        if stable.len() + partial.len() + MAX_TOKENS > CONTEXT as usize {
            return None;
        }
        if !stable[..keep].starts_with(&self.cached) {
            self.cached.clear();
            self.ctx.clear_kv_cache();
        }
        while self.cached.len() < keep {
            if job.id != LATEST.load(Relaxed) {
                return None;
            }
            // In pieces, so a newer request doesn't wait for a whole rebuild (~350 ms).
            let piece = stable[self.cached.len()..keep.min(self.cached.len() + 256)].to_vec();
            if self.feed(&piece, 0, self.cached.len()).is_none() {
                self.cached.clear();
                self.ctx.clear_kv_cache();
                return None;
            }
            self.cached.extend(piece);
        }
        self.ctx.clear_kv_cache_seq(Some(1), None, None).ok()?;
        self.ctx.copy_kv_cache_seq(0, 1, None, None).ok()?;
        let tail = [&stable[keep..], &partial[..]].concat();
        if tail.is_empty() {
            return None;
        }
        let mut pos = keep;
        let mut ix = self.feed(&tail, 1, pos)?;
        pos += tail.len();
        let (mut bytes, mut logprobs) = (Vec::new(), Vec::new());
        for step in 0..MAX_TOKENS {
            if job.id != LATEST.load(Relaxed) {
                return None;
            }
            let logits = self.ctx.get_logits_ith(ix);
            // Log-probabilities are among the allowed tokens, so the first one's is given the typed space.
            let allowed = |token: &usize| !(heal && step == 0) || self.spaced.get(*token) == Some(&true);
            let best = (0..logits.len()).filter(allowed).max_by(|&a, &b| logits[a].total_cmp(&logits[b]))?;
            let token = LlamaToken(best as i32);
            let top = logits[best];
            let total = (0..logits.len()).filter(allowed).map(|other| (logits[other] - top).exp()).sum::<f32>();
            if vocab.is_eog(token) {
                break;
            }
            if vocab.is_control(token) {
                return None;
            }
            let piece = vocab.token_to_piece(token, false, None);
            if let Some(newline) = piece.iter().position(|&byte| byte == b'\n') {
                bytes.extend(&piece[..newline]);
                break;
            }
            bytes.extend(piece);
            logprobs.push(-total.ln());
            ix = self.feed(&[token], 1, pos)?;
            pos += 1;
        }
        if !confident(&logprobs, crate::theme::threshold()) {
            return None;
        }
        // A character cut off by the token limit.
        let valid = std::str::from_utf8(&bytes).map_or_else(|error| error.valid_up_to(), str::len);
        // The typed space isn't suggested again.
        Some(String::from_utf8_lossy(&bytes[usize::from(heal).min(valid)..valid]).into_owned())
    }

    /// Decodes `tokens` into `seq` from `pos`; returns the batch index of the last token's logits.
    fn feed(&mut self, tokens: &[LlamaToken], seq: i32, pos: usize) -> Option<i32> {
        self.batch.clear();
        for (ix, &token) in tokens.iter().enumerate() {
            self.batch.add(token, (pos + ix) as i32, &[seq], ix == tokens.len() - 1).ok()?;
        }
        self.ctx.decode(&mut self.batch).ok()?;
        Some(self.batch.n_tokens() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_splits_before_the_word_and_keeps_its_start() {
        assert_eq!(prompt("Dear Anna, thanks for the bo"), ("Dear Anna, thanks for the", " bo"));
        assert_eq!(prompt("Hi"), ("", "Hi"));
        assert_eq!(prompt("- milk\n"), ("- milk", "\n"));
        // A long note starts at a line, and the start doesn't move while a few words are typed.
        let note = "Zeile mit Umlauten: äöü\n".repeat(200);
        let (stable, _) = prompt(&note);
        assert!(stable.len() >= 1900 && stable.len() <= 3100, "{}", stable.len());
        assert!(stable.starts_with("Zeile"));
        let longer = format!("{note}more words here");
        assert!(prompt(&longer).0.starts_with(stable));
        // One very long line has no line start to begin at.
        let line = "ü".repeat(3000);
        assert!(prompt(&line).1.len() <= 3100);
    }

    #[test]
    fn shows_only_confident_suggestions() {
        assert!(confident(&[-0.01, -0.2, -0.05], 0.2));
        assert!(!confident(&[-0.01, -3.5, -0.05], 0.2));
        // About 0.16: shown when suggesting often, not by default.
        assert!(confident(&[-1.0, -2.0, -0.5], 0.1));
        assert!(!confident(&[-1.0, -2.0, -0.5], 0.2));
        assert!(!confident(&[], 0.1));
    }

    #[test]
    fn keeps_only_new_text() {
        assert_eq!(keep(" milk  ", "Buy", &[]).as_deref(), Some(" milk"));
        assert_eq!(keep("  ", "Buy", &[]), None);
        assert_eq!(keep(" milk", "- Buy", &["- Buy milk and eggs".into()]), None);
        assert_eq!(keep(" milk", "- Buy", &["".into(), "- Sell".into()]).as_deref(), Some(" milk"));
    }

    /// Run with `cargo test --release -- --ignored --nocapture suggests` once the model is downloaded.
    #[test]
    #[ignore]
    fn suggests() {
        for before in ["# Einkaufsliste\n\n- Milch\n- Brot\n- ", "To install the package, run", "To install the package, run ", "To install the package, run `", "Meeting notes: we decided to "] {
            let start = std::time::Instant::now();
            let answer = futures::executor::block_on(suggest(before, "")).ok().flatten();
            println!("{before:?} -> {answer:?} ({:?})", start.elapsed());
        }
    }
}
