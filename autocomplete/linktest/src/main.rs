//! 1. Cactus (libc++) and llama.cpp (libstdc++) link into one binary.
//! 2. Copying a hybrid model's state (seq 0 -> 1) gives exactly the output of decoding from scratch.
//! 3. Per-keystroke latency of that cached path, and of a full rebuild.

use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{LogOptions, send_logs_to_tracing};
use std::num::NonZeroU32;
use std::time::Instant;

unsafe extern "C" {
    fn cactus_last_error() -> *const std::ffi::c_char;
}

const GENERATE: usize = 12;

/// Feeds `tokens` into `seq` from position `pos`; returns the batch index whose logits to sample.
fn feed(ctx: &mut LlamaContext, batch: &mut LlamaBatch, tokens: &[LlamaToken], seq: i32, pos: i32) -> i32 {
    batch.clear();
    for (i, &t) in tokens.iter().enumerate() {
        batch.add(t, pos + i as i32, &[seq], i == tokens.len() - 1).unwrap();
    }
    ctx.decode(batch).unwrap();
    batch.n_tokens() - 1
}

fn generate(ctx: &mut LlamaContext, batch: &mut LlamaBatch, mut idx: i32, seq: i32, mut pos: i32) -> Vec<LlamaToken> {
    let mut sampler = LlamaSampler::greedy();
    let mut out = vec![];
    for _ in 0..GENERATE {
        let t = sampler.sample(ctx, idx);
        out.push(t);
        idx = feed(ctx, batch, &[t], seq, pos);
        pos += 1;
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (path, text_file, threads) = (&args[1], &args[2], args[3].parse().unwrap());
    let _ = unsafe { cactus_last_error() }; // a real call, so the linker must resolve Cactus
    println!("cactus linked");
    send_logs_to_tracing(LogOptions::default().with_logs_enabled(false));

    let backend = LlamaBackend::init().unwrap();
    let model = LlamaModel::load_from_file(&backend, path, &LlamaModelParams::default()).unwrap();
    println!("{path}: recurrent {}, hybrid {}", model.is_recurrent(), model.is_hybrid());
    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(2048))
        .with_n_batch(2048)
        .with_n_seq_max(2)
        .with_n_threads(threads)
        .with_n_threads_batch(threads);
    let mut ctx = model.new_context(&backend, params).unwrap();
    let mut batch = LlamaBatch::new(2048, 2);
    let vocab = model.vocab();

    // A note cut mid-word: the stable part ends at the last word boundary before the caret.
    let text = std::fs::read_to_string(text_file).unwrap();
    let note: String = text.chars().take(2000).collect();
    let boundary = note.rfind(' ').unwrap() + 1;
    let (stable, partial) = (&note[..boundary], &note[boundary..note.len().min(boundary + 4)]);
    let stable_tokens = vocab.tokenize(stable.as_bytes(), true, false);
    let partial_tokens = vocab.tokenize(partial.as_bytes(), false, false);
    let n = stable_tokens.len() as i32;
    println!("stable {} chars = {} tokens, partial word {partial:?} = {} tokens", stable.len(), n, partial_tokens.len());
    let show = |tokens: &[LlamaToken]| {
        String::from_utf8_lossy(&tokens.iter().flat_map(|&t| vocab.token_to_piece(t, false, None)).collect::<Vec<_>>()).into_owned()
    };

    // Reference: decoded from scratch in seq 1, in the same two steps as the cached path, so a difference can only
    // come from the copy (one-batch decoding rounds differently and can flip near-ties in greedy decoding).
    ctx.clear_kv_cache();
    let start = Instant::now();
    feed(&mut ctx, &mut batch, &stable_tokens, 1, 0);
    let rebuild_ms = start.elapsed().as_secs_f64() * 1e3;
    let idx = feed(&mut ctx, &mut batch, &partial_tokens, 1, n);
    let reference = generate(&mut ctx, &mut batch, idx, 1, n + partial_tokens.len() as i32);
    println!("from scratch: {:?} (prefill {rebuild_ms:.0} ms)", show(&reference));

    // Cached: the stable part once in seq 0, then per keystroke copy it to seq 1 and feed only the partial word.
    ctx.clear_kv_cache();
    feed(&mut ctx, &mut batch, &stable_tokens, 0, 0);
    let mut times = vec![];
    for round in 0..21 {
        let start = Instant::now();
        ctx.clear_kv_cache_seq(Some(1), None, None).unwrap();
        ctx.copy_kv_cache_seq(0, 1, None, None).unwrap();
        let idx = feed(&mut ctx, &mut batch, &partial_tokens, 1, n);
        let out = generate(&mut ctx, &mut batch, idx, 1, n + partial_tokens.len() as i32);
        times.push(start.elapsed().as_secs_f64() * 1e3);
        assert_eq!(out, reference, "round {round}: cached output {:?} differs", show(&out));
    }
    times.sort_by(f64::total_cmp);
    println!("cached path matches from-scratch output in 21 rounds");
    println!("per keystroke (copy + partial word + {GENERATE} tokens): p50 {:.1} ms, max {:.1} ms", times[10], times[20]);
}
