//! Suggests how the line goes on, as grey text after the caret (autocomplete/PLAN.md): a 230M-parameter model
//! fine-tuned on notes, 144 MB, run on this computer by llama.cpp on one background thread.

use crate::caption;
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
    io::Write,
    num::NonZeroU32,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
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

fn path() -> PathBuf {
    folder().join(caption::local(REVISION, FILE))
}

pub fn downloaded() -> bool {
    path().exists()
}

/// Gives the file of versions up to 0.2.0 its new name.
pub fn adopt() {
    caption::adopt_file(&folder(), REVISION, FILE, BYTES);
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
        .spawn(async move { caption::fetch(&folder(), REVISION, FILE, BYTES, &url).map_err(|error| error.to_string()) })
        .shared();
    cx.set_global(Downloading(task.clone()));
    task
}

/// How far the running download is, from 0 to 1.
pub fn progress(cx: &App) -> Option<f32> {
    cx.try_global::<Downloading>().filter(|Downloading(task)| task.peek().is_none())?;
    let bytes = fs::metadata(path().with_added_extension("part")).map_or(0, |metadata| metadata.len());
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

/// The rest of a title being typed on a note's first line, `#` and maybe its start, without the model, which only
/// guesses there (a README badge, someone's migration). First a title the user keeps writing with a date in it, for
/// today, then an earlier title that starts the same, then today's date. `None` for any other line.
pub fn title(line: &str, titles: &[String], today: &str) -> Option<String> {
    let rest = line.strip_prefix('#')?.trim_start_matches('#');
    let (gap, typed) = if rest.is_empty() { (" ", "") } else { ("", rest.strip_prefix(' ')?.trim_start()) };
    let unused = |title: &String| !titles.contains(title);
    let dated = titles.iter().filter_map(|title| Some(title.replace(date(title)?, today))).filter(unused);
    let dated: Vec<_> = dated.collect();
    // A typed start picks among the earlier titles too; nothing typed doesn't repeat one.
    let earlier = titles.iter().filter(|_| !typed.is_empty()).cloned();
    let mut candidates = dated.into_iter().chain(earlier).chain([today.to_string()]);
    let starts = |title: &String| title.get(..typed.len()).is_some_and(|head| head.eq_ignore_ascii_case(typed));
    let pick = candidates.find(|title| title.len() > typed.len() && starts(title))?;
    Some(format!("{gap}{}", &pick[typed.len()..]))
}

/// The first date in `text` written as `2024-05-31`.
fn date(text: &str) -> Option<&str> {
    let shape = |ix: usize| {
        text.get(ix..ix + 10).filter(|date| {
            let dash = |at| at == 4 || at == 7;
            date.bytes().enumerate().all(|(at, byte)| if dash(at) { byte == b'-' } else { byte.is_ascii_digit() })
        })
    };
    (0..text.len()).find_map(shape)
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
/// Bias, then the weights of `features`.
const SHIPPED: [f64; 5] = [1.465087, -0.060208, 1.453136, 0.343088, -0.027941];
/// The weights in use: `SHIPPED` refit to this computer's Tab and Esc presses when the model loads.
static WEIGHTS: OnceLock<[f64; 5]> = OnceLock::new();
/// The suggestion shown last, until it is taken or dropped (`outcome`).
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

struct Shown {
    /// What the model read, and what it suggested.
    before: String,
    suggestion: String,
    features: [f64; 4],
}
/// How strongly the refit stays at `SHIPPED`: about as much as a hundred presses. Per weight, times the square of
/// its feature's spread, since token counts vary about twelve times as much as log-probabilities.
const PRIOR: [f64; 5] = [20., 20., 20., 20., 20. * 144.];

/// Mean, lowest and first log-probability, and how many tokens.
fn features(logprobs: &[f32]) -> Option<[f64; 4]> {
    let &first = logprobs.first()?;
    let n = logprobs.len() as f64;
    let mean = logprobs.iter().map(|&lp| lp as f64).sum::<f64>() / n;
    let min = logprobs.iter().copied().fold(0., f32::min);
    Some([mean, min as f64, first as f64, n])
}

fn probability(weights: &[f64; 5], features: &[f64; 4]) -> f64 {
    let z = weights[0] + weights[1..].iter().zip(features).map(|(w, x)| w * x).sum::<f64>();
    1. / (1. + (-z).exp())
}

/// The suggestion's features if it is likely enough to be taken.
fn confident(logprobs: &[f32], threshold: f32) -> Option<[f64; 4]> {
    let features = features(logprobs)?;
    let weights = if crate::theme::learn() { WEIGHTS.get().unwrap_or(&SHIPPED) } else { &SHIPPED };
    (probability(weights, &features) >= threshold as f64).then_some(features)
}

fn feedback_file() -> PathBuf {
    folder().join("feedback.jsonl")
}

/// Records whether the suggestion shown last was taken (Tab, Ctrl+Right, typed out) or dropped, once, with the text
/// the model read, while learning is on: the filter refits to it, and it can train a later model.
pub fn outcome(taken: bool) {
    let Some(shown) = SHOWN.lock().ok().and_then(|mut shown| shown.take()) else { return };
    if !crate::theme::learn() {
        return;
    }
    let line = serde_json::json!({
        "taken": taken, "features": shown.features, "before": shown.before, "suggestion": shown.suggestion,
    });
    let file = fs::OpenOptions::new().create(true).append(true).open(feedback_file());
    file.and_then(|mut file| writeln!(file, "{line}")).ok();
}

fn read_feedback() -> Vec<(bool, [f64; 4])> {
    fs::read_to_string(feedback_file()).unwrap_or_default().lines().filter_map(press).collect()
}

/// Whether a suggestion was taken, and its features, from a line of the feedback file.
fn press(line: &str) -> Option<(bool, [f64; 4])> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    Some((value["taken"].as_bool()?, serde_json::from_value(value["features"].clone()).ok()?))
}

/// Newton's method on the log loss of `presses`, pulled towards `SHIPPED`, so a few presses barely move it.
fn refit(presses: &[(bool, [f64; 4])]) -> [f64; 5] {
    let mut weights = SHIPPED;
    for _ in 0..20 {
        // Gradient in the last column, beside the Hessian.
        let mut system = [[0.; 6]; 5];
        for i in 0..5 {
            system[i][i] = PRIOR[i];
            system[i][5] = PRIOR[i] * (weights[i] - SHIPPED[i]);
        }
        for (taken, features) in presses {
            let x = [1., features[0], features[1], features[2], features[3]];
            let p = probability(&weights, features);
            for i in 0..5 {
                system[i][5] += (p - f64::from(u8::from(*taken))) * x[i];
                for j in 0..5 {
                    system[i][j] += p * (1. - p) * x[i] * x[j];
                }
            }
        }
        // Gaussian elimination; the matrix is positive definite, so no pivoting.
        for i in 0..5 {
            for k in i + 1..5 {
                let factor = system[k][i] / system[i][i];
                for j in i..6 {
                    system[k][j] -= factor * system[i][j];
                }
            }
        }
        for i in (0..5).rev() {
            let step = (system[i][5] - (i + 1..5).map(|j| system[i][j] * system[j][5]).sum::<f64>()) / system[i][i];
            system[i][5] = step;
            weights[i] -= step;
        }
    }
    weights
}

/// llama.cpp, set up once for the process: autocomplete and captioning share it, since it can't be set up twice.
pub fn backend() -> Option<&'static LlamaBackend> {
    static BACKEND: OnceLock<Option<LlamaBackend>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            send_logs_to_tracing(LogOptions::default().with_logs_enabled(false));
            LlamaBackend::init().ok()
        })
        .as_ref()
}

fn run(inbox: mpsc::Receiver<Job>) {
    // Returning drops `inbox`, so every request resolves to nothing.
    let Some(backend) = backend() else { return };
    let model = match LlamaModel::load_from_file(backend, path(), &LlamaModelParams::default()) {
        Ok(model) => model,
        Err(error) => return eprintln!("can't load the autocomplete model: {error}"),
    };
    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(CONTEXT))
        .with_n_batch(CONTEXT)
        .with_n_seq_max(2)
        .with_n_threads(THREADS)
        .with_n_threads_batch(THREADS);
    let ctx = match model.new_context(backend, params) {
        Ok(ctx) => ctx,
        Err(error) => return eprintln!("can't start the autocomplete model: {error}"),
    };
    WEIGHTS.set(refit(&read_feedback())).ok();
    let vocab = model.vocab();
    let piece = |token| vocab.token_to_piece(LlamaToken(token), false, None);
    let spaced = (0..vocab.n_tokens()).map(|token| piece(token).first() == Some(&b' ')).collect();
    let markup = (0..vocab.n_tokens()).map(|token| piece(token).iter().any(|byte| b"[]()<>/`".contains(byte)));
    let markup = markup.collect();
    let mut engine =
        Engine { model: &model, ctx, batch: LlamaBatch::new(CONTEXT as usize, 2), cached: Vec::new(), spaced, markup };
    while let Ok(mut job) = inbox.recv() {
        while let Ok(newer) = inbox.try_recv() {
            job = newer;
        }
        let shown = engine.complete(&job).and_then(|(text, features)| Some((keep(&text, &job.line, &job.below)?, features)));
        if let Ok(mut last) = SHOWN.lock() {
            *last = shown.as_ref().map(|(text, features)| Shown {
                before: format!("{}{}", job.stable, job.partial),
                suggestion: text.clone(),
                features: *features,
            });
        }
        job.reply.send(shown.map(|(text, _)| text)).ok();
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
    /// Which tokens hold link, HTML, path or code characters.
    markup: Vec<bool>,
}

impl Engine<'_> {
    /// Greedy decoding up to the end of the line. Seq 0 holds the stable part (PLAN.md §9): each request copies it
    /// to seq 1 and decodes only what is new there, the partial word and a few tokens, about 50 ms.
    fn complete(&mut self, job: &Job) -> Option<(String, [f64; 4])> {
        let vocab = self.model.vocab();
        let stable = vocab.tokenize(job.stable.as_bytes(), true, false);
        // After a space the model would read a lone space token, rare in training since words carry their space
        // (" the"): leave it out and start with a token that brings one. On held-out cases ending in a space this
        // shows 16 % instead of 11 % and saves 1.8x the characters.
        let heal = job.partial == " ";
        // A heading goes on in words: in an empty note "#" would otherwise become a README badge.
        let heading = job.line.trim_start().starts_with('#');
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
            let allowed = |token: &usize| {
                (!(heal && step == 0) || self.spaced.get(*token) == Some(&true))
                    && !(heading && self.markup.get(*token) == Some(&true))
            };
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
        let features = confident(&logprobs, crate::theme::threshold())?;
        // A character cut off by the token limit.
        let valid = std::str::from_utf8(&bytes).map_or_else(|error| error.valid_up_to(), str::len);
        // The typed space isn't suggested again.
        Some((String::from_utf8_lossy(&bytes[usize::from(heal).min(valid)..valid]).into_owned(), features))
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
        assert!(confident(&[-0.01, -0.2, -0.05], 0.2).is_some());
        assert!(confident(&[-0.01, -3.5, -0.05], 0.2).is_none());
        // About 0.14: shown when suggesting often, not by default.
        assert!(confident(&[-1.0, -2.0, -0.5], 0.1).is_some());
        assert!(confident(&[-1.0, -2.0, -0.5], 0.2).is_none());
        assert!(confident(&[], 0.1).is_none());
        // Always: anything the model came up with.
        assert!(confident(&[-1.0, -3.5, -0.05], 0.0).is_some());
    }

    #[test]
    fn reads_presses_back() {
        let line = serde_json::json!({"taken": true, "features": [-0.5, -1.0, -0.2, 4.0], "before": "a\tb", "suggestion": " c"});
        assert_eq!(press(&line.to_string()), Some((true, [-0.5, -1.0, -0.2, 4.0])));
        assert_eq!(press("1\t-0.5\t-1\t-0.2\t4"), None);
    }

    #[test]
    fn refits_to_presses_but_not_to_a_few() {
        assert_eq!(refit(&[]), SHIPPED);
        // Someone who never takes long suggestions.
        let presses = |count| {
            (0..count).map(|ix| (ix % 2 == 0, [-0.3, -1.0, -0.2, if ix % 2 == 0 { 3. } else { 15. }])).collect::<Vec<_>>()
        };
        let p = |weights, n| probability(&weights, &[-0.3, -1.0, -0.2, n]);
        let few = refit(&presses(4));
        assert!((p(few, 15.) - p(SHIPPED, 15.)).abs() < 0.1, "{few:?}");
        let many = refit(&presses(400));
        // Shipped: 0.39 and 0.47.
        assert!(p(many, 15.) < 0.25 && p(many, 3.) > 0.65, "{many:?} {} {}", p(many, 15.), p(many, 3.));
    }

    #[test]
    fn suggests_titles() {
        let titles = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let today = "2026-12-20";
        let plain = titles(&["Python basics", "Prompts", "Readme"]);
        assert_eq!(title("#", &plain, today).as_deref(), Some(" 2026-12-20"));
        assert_eq!(title("# ", &plain, today).as_deref(), Some("2026-12-20"));
        assert_eq!(title("# Pr", &plain, today).as_deref(), Some("ompts"));
        assert_eq!(title("## py", &plain, today).as_deref(), Some("thon basics"));
        assert_eq!(title("# Readme", &plain, today), None);
        assert_eq!(title("# Zebra", &plain, today), None);
        assert_eq!(title("#tag", &plain, today), None);
        assert_eq!(title("- item", &plain, today), None);
        let dated = titles(&["Standup 2026-12-19", "Readme"]);
        assert_eq!(title("# ", &dated, today).as_deref(), Some("Standup 2026-12-20"));
        assert_eq!(title("# R", &dated, today).as_deref(), Some("eadme"));
        // Already written today.
        let done = titles(&["Standup 2026-12-20", "Standup 2026-12-19"]);
        assert_eq!(title("# ", &done, today).as_deref(), Some("2026-12-20"));
        assert_eq!(date("Ünïcode 2026-01-02 x"), Some("2026-01-02"));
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
        for before in ["#", "# Einkaufsliste\n\n- Milch\n- Brot\n- ", "To install the package, run", "To install the package, run ", "To install the package, run `", "Meeting notes: we decided to "] {
            let start = std::time::Instant::now();
            let answer = futures::executor::block_on(suggest(before, "")).ok().flatten();
            println!("{before:?} -> {answer:?} ({:?})", start.elapsed());
        }
    }
}
