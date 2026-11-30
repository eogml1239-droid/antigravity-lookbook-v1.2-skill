//! 실행 파이프라인: 단일 실행, 청크 병렬 실행, 통계.

use crate::api::*;
use crate::heur::*;
use crate::record::*;
use crate::util::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct RunOut {
    pub rec: Value,
    pub resp: Value,
    pub sigs: Sigs,
}

fn nonempty(d: Option<&Value>) -> bool {
    d.is_some_and(|v| match v {
        Value::Object(m) => !m.is_empty(),
        Value::Null => false,
        _ => true,
    })
}

fn budget_for(src_tok: usize) -> usize {
    OVERHEAD_FLOOR + (BUDGET_RATIO * src_tok as f64) as usize
}

/// 단일 윈도우(또는 청크 하나)를 압축한다. `chunk_units` 가 있으면 파일 쓰기·병합을 건너뛴다.
pub fn run_core(
    p: &Paths,
    text: &str,
    mode: &str,
    out_path: Option<&Path>,
    digest: Option<&Value>,
    turn: i64,
    chunk_units: Option<Vec<Unit>>,
) -> RunOut {
    let is_chunk = chunk_units.is_some();
    if !is_chunk {
        p.ensure_dirs();
    }
    let units = chunk_units.unwrap_or_else(|| split_units(text));
    let cands = pick_candidates(&units, 40);
    let empty = json!({});
    let state = json!({"digest": if nonempty(digest) { digest.unwrap() } else { &empty }, "units": units.iter().map(|u| u.text.as_str()).collect::<Vec<_>>()});
    let questions = build_questions(&state, &cands, &units);
    let resp = call_jev(p, &state, &questions, mode, mode == "sim");
    let sigs: Sigs = if mode == "sim" {
        sim_signals(&units, &cands, nonempty(digest))
            .into_iter()
            .map(|(k, v)| (k, Signal { score: v, value: json!(v >= 0.5) }))
            .collect()
    } else {
        normalize(&resp)
    };
    let ledger = ledger_last(p);
    let mut rec = assemble(p, &units, &cands, &sigs, mode, ledger.as_deref(), turn);
    let has_error = resp.get("error").is_some();
    if !is_chunk && !has_error {
        if let Some(d) = digest {
            rec = merge_records(d, &rec);
        }
    }
    let ambiguity = sigs.get("ambiguity").map_or(0.0, |s| s.score);
    probe_record(&mut rec, ambiguity);
    let src_tok = est_tokens(text);
    let budget = budget_for(src_tok);
    let cache_hit = resp.get("cache_hit").and_then(Value::as_bool).unwrap_or(false);
    let usage = resp.get("usage").cloned().unwrap_or(json!({}));
    if cache_hit {
        rec["cache_hit"] = json!(true);
    }
    let in_tok = usage.get("input_tokens").cloned().unwrap_or(Value::Null);
    if in_tok.as_f64().is_some_and(|n| n != 0.0) && !cache_hit {
        rec["cost"] = json!({
            "request_input_tokens": in_tok,
            "request_output_tokens": usage.get("output_tokens").cloned().unwrap_or(Value::Null),
        });
    }
    enforce_budget(&mut rec, budget);
    if !is_chunk {
        let out = out_path.expect("out_path required for non-chunk runs");
        let _ = write_json(out, &rec);
        append_ledger(
            p,
            "write",
            out.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            Some(json!({"units": units.len()})),
        );
        if !has_error {
            append_stats(p, &rec, mode, src_tok, &sigs);
        }
    }
    RunOut { rec, resp, sigs }
}

pub fn run(p: &Paths, text: &str, mode: &str, out_path: &Path, digest: Option<&Value>, turn: i64) -> (Value, Value) {
    let o = run_core(p, text, mode, Some(out_path), digest, turn, None);
    (o.rec, o.resp)
}

/// 32k 토큰 단위(3.2k 겹침)로 자른다. 인덱스는 문자(코드포인트) 기준.
pub fn split_into_chunks(text: &str, max_tokens: usize, overlap_tokens: usize) -> Result<Vec<String>, String> {
    if overlap_tokens >= max_tokens {
        return Err("overlap_tokens must be non-negative and less than max_tokens".into());
    }
    let chars: Vec<char> = text.chars().collect();
    let (max_chars, overlap_chars) = (max_tokens * 2, overlap_tokens * 2);
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let end = (start + max_chars).min(chars.len());
        chunks.push(chars[start..end].iter().collect());
        if start + max_chars >= chars.len() {
            break;
        }
        start = start + max_chars - overlap_chars;
    }
    Ok(chunks)
}

/// 긴 입력을 청크로 나눠 4개 스레드로 병렬 압축한 뒤 병합한다. API 오류 시 `(None, resp)`.
pub fn run_chunked(p: &Paths, text: &str, mode: &str, out_path: &Path, digest: Option<&Value>, turn: i64) -> (Option<Value>, Value) {
    let chunks = split_into_chunks(text, 32000, 3200).expect("valid chunk params");
    if chunks.is_empty() {
        let (r, resp) = run(p, text, mode, out_path, digest, turn);
        return (Some(r), resp);
    }

    let mut chunk_units: Vec<Vec<Unit>> = Vec::new();
    let mut unit_count = 0;
    for c in &chunks {
        let mut units = split_units(c);
        for (i, u) in units.iter_mut().enumerate() {
            u.id = format!("u{}", unit_count + i + 1);
        }
        unit_count += units.len();
        chunk_units.push(units);
    }

    let results: Vec<Mutex<Option<RunOut>>> = chunks.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4.min(chunks.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= chunks.len() {
                        break;
                    }
                    let out = run_core(p, &chunks[i], mode, None, digest, turn, Some(chunk_units[i].clone()));
                    *results[i].lock().unwrap() = Some(out);
                }
            });
        }
    });
    let results: Vec<RunOut> = results.into_iter().map(|m| m.into_inner().unwrap().expect("chunk result")).collect();

    if let Some(bad) = results.iter().find(|r| r.resp.get("error").is_some()) {
        return (None, bad.resp.clone());
    }

    let records: Vec<&Value> = results.iter().map(|r| &r.rec).collect();
    let mut merged = records[0].clone();
    for r in &records[1..] {
        merged = merge_records(&merged, r);
    }
    if let Some(d) = digest {
        merged = merge_records(d, &merged);
    }

    merged["compressed_at"]["unit_count"] = json!(unit_count);
    let mut seen = HashSet::new();
    let redactions: Vec<Value> = records
        .iter()
        .flat_map(|r| r.get("redactions").and_then(Value::as_array).cloned().unwrap_or_default())
        .filter(|u| seen.insert(u.as_str().unwrap_or("").to_string()))
        .collect();
    merged["redactions"] = Value::Array(redactions);
    if let Value::Object(m) = &mut merged {
        for k in ["budget", "cost", "cache_hit"] {
            m.shift_remove(k);
        }
    }
    let costs: Vec<&Value> = records.iter().filter_map(|r| r.get("cost")).collect();
    if !costs.is_empty() {
        let sum = |name: &str| -> i64 { costs.iter().map(|c| c.get(name).and_then(Value::as_i64).unwrap_or(0)).sum() };
        merged["cost"] = json!({"request_input_tokens": sum("request_input_tokens"), "request_output_tokens": sum("request_output_tokens")});
    }
    if records.iter().all(|r| r.get("cache_hit").and_then(Value::as_bool).unwrap_or(false)) {
        merged["cache_hit"] = json!(true);
    }

    let ambiguity = results.iter().map(|r| normalize(&r.resp).get("ambiguity").map_or(0.0, |s| s.score)).fold(f64::MIN, f64::max);
    probe_record(&mut merged, ambiguity);
    enforce_budget(&mut merged, budget_for(est_tokens(text)));

    for (i, r) in records.iter().enumerate() {
        let _ = write_json(Path::new(&format!("{}.chunk{i}", out_path.display())), r);
    }
    let _ = write_json(out_path, &merged);
    append_ledger(
        p,
        "write",
        out_path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
        Some(json!({"units": unit_count, "chunks": chunks.len()})),
    );

    // 청크별 질문 점수 평균(경로·유닛 단위 키는 제외)
    let mut question_scores: indexmap::IndexMap<String, Vec<f64>> = indexmap::IndexMap::new();
    for r in &results {
        for (k, s) in &r.sigs {
            if !k.starts_with('_') && !k.contains("__") {
                question_scores.entry(k.clone()).or_default().push(s.score);
            }
        }
    }
    let rolled: Sigs = question_scores
        .into_iter()
        .map(|(k, v)| (k, Signal { score: v.iter().sum::<f64>() / v.len() as f64, value: Value::Null }))
        .collect();
    append_stats(p, &merged, mode, est_tokens(text), &rolled);
    (Some(merged), results[0].resp.clone())
}

pub fn append_stats(p: &Paths, rec: &Value, mode: &str, src_tok: usize, sigs: &Sigs) {
    p.ensure_dirs();
    let b = rec.get("budget");
    let len = |k: &str| rec.get(k).and_then(Value::as_array).map_or(0, Vec::len);
    let questions: serde_json::Map<String, Value> = sigs
        .iter()
        .filter(|(k, _)| !k.starts_with('_') && !k.contains("__"))
        .map(|(k, s)| (k.clone(), json!(round_n(s.score, 3))))
        .collect();
    let row = json!({
        "ts": now_iso(),
        "mode": mode,
        "src_tok": src_tok,
        "record_tok": b.and_then(|b| b.get("record_tokens")).cloned().unwrap_or(Value::Null),
        "budget_tok": b.and_then(|b| b.get("budget_tokens")).cloned().unwrap_or(Value::Null),
        "probe": rec.get("probe").cloned().unwrap_or(Value::Null),
        "n_artifacts": len("artifacts"),
        "n_decisions": len("decisions"),
        "n_parked": len("parked"),
        "questions": Value::Object(questions),
    });
    let _ = append_line(&p.stats, &py_dumps(&row, false));
}

pub fn print_stats(p: &Paths) {
    let Ok(text) = std::fs::read_to_string(&p.stats) else {
        println!("NO_STATS");
        return;
    };
    let rows: Vec<Value> = text.lines().filter(|l| !l.trim().is_empty()).filter_map(|l| serde_json::from_str(l).ok()).collect();
    println!("runs: {}", rows.len());
    let mut qkeys: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get("questions").and_then(Value::as_object))
        .flat_map(|m| m.keys().cloned())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    qkeys.sort();
    let vals_of = |q: &str| -> Vec<f64> {
        rows.iter().filter_map(|r| r.get("questions")?.get(q)?.as_f64()).collect()
    };
    println!("--- per-question confidence ---");
    for q in &qkeys {
        let vals = vals_of(q);
        if vals.is_empty() {
            continue;
        }
        let mean = vals.iter().sum::<f64>() / vals.len() as f64;
        let amb = vals.iter().filter(|v| **v > 0.3 && **v < 0.7).count();
        println!("{q}: n={} mean={mean:.2} ambiguous={amb}/{}", vals.len(), vals.len());
    }
    println!("--- compression ---");
    let src = |r: &Value| r.get("src_tok").and_then(Value::as_f64).filter(|v| *v != 0.0);
    let ratios: Vec<f64> = rows
        .iter()
        .filter_map(|r| {
            let rt = r.get("record_tok").and_then(Value::as_f64).filter(|v| *v != 0.0)?;
            let st = src(r).filter(|s| *s >= MIN_SOURCE_TOKENS as f64)?;
            Some(rt / st)
        })
        .collect();
    let excluded = rows.iter().filter(|r| src(r).is_some_and(|s| s < MIN_SOURCE_TOKENS as f64)).count();
    if ratios.is_empty() {
        println!("ratio: no eligible runs (excluded={excluded} below MIN_SOURCE_TOKENS)");
    } else {
        let mean = ratios.iter().sum::<f64>() / ratios.len() as f64;
        let min = ratios.iter().cloned().fold(f64::MAX, f64::min);
        let max = ratios.iter().cloned().fold(f64::MIN, f64::max);
        println!("ratio mean={:.1}% min={:.1}% max={:.1}% (n={}, excluded={excluded})", mean * 100.0, min * 100.0, max * 100.0, ratios.len());
    }
    println!("--- suggestions ---");
    for q in &qkeys {
        let vals = vals_of(q);
        if vals.len() >= 5 && vals.iter().all(|v| *v > 0.3 && *v < 0.7) {
            println!("PRUNE CANDIDATE: {q} (always ambiguous, {} runs)", vals.len());
        }
    }
}
