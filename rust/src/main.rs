use clap::{Parser, ValueEnum};
use jacc::heur::TOY_WINDOW;
use jacc::run::{print_stats, run, run_chunked};
use jacc::util::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Copy, Clone, PartialEq, ValueEnum)]
enum Mode {
    Auto,
    Api,
    Sim,
}

/// JACC — Jev-Anchored Context Compression runner (Rust port).
#[derive(Parser)]
#[command(name = "jacc", version)]
struct Args {
    /// 압축할 윈도우 텍스트 파일
    #[arg(long)]
    input: Option<PathBuf>,
    /// 출력 레코드 경로 (기본: <BASE>/records/jacc-<UTC>.json)
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "auto")]
    mode: Mode,
    #[arg(long)]
    selftest: bool,
    /// 이전 레코드(digest) 경로: 새 레코드와 병합
    #[arg(long)]
    merge: Option<PathBuf>,
    #[arg(long, default_value_t = 0)]
    turn: i64,
    #[arg(long)]
    chunked: bool,
    #[arg(long)]
    stats: bool,
}

fn read_utf8_sig(path: &std::path::Path) -> std::io::Result<String> {
    let s = std::fs::read_to_string(path)?;
    Ok(s.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(s))
}

fn api_error(resp: &Value) {
    let body: String = resp.get("body").and_then(Value::as_str).unwrap_or("").chars().take(200).collect();
    let err = match resp.get("error") {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => "None".into(),
    };
    eprintln!("API ERROR: {err} {body}");
}

fn main() -> ExitCode {
    let a = Args::parse();
    let p = Paths::from_env();
    if a.stats {
        print_stats(&p);
        return ExitCode::SUCCESS;
    }
    let has_key = std::env::var(ENV_KEY).is_ok_and(|k| !k.is_empty());
    let mut mode = match a.mode {
        Mode::Auto => if has_key { "api" } else { "sim" },
        Mode::Api => "api",
        Mode::Sim => "sim",
    };
    let mut text = TOY_WINDOW.to_string();
    let mut digest: Option<Value> = None;
    let out: PathBuf;
    if a.selftest {
        out = p.records.join("selftest.json");
        mode = "sim";
    } else {
        let Some(input) = &a.input else {
            eprintln!("ERROR: --input 필요");
            return ExitCode::from(2);
        };
        text = match read_utf8_sig(input) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("ERROR: {}: {e}", input.display());
                return ExitCode::from(2);
            }
        };
        let t = est_tokens(&text);
        if t < MIN_SOURCE_TOKENS {
            println!(
                "{}",
                py_dumps(&json!({"skipped": true, "reason": "below_min_source_tokens", "source_tokens": t, "min": MIN_SOURCE_TOKENS}), false)
            );
            return ExitCode::SUCCESS;
        }
        let ts = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        out = a.out.clone().unwrap_or_else(|| p.records.join(format!("jacc-{ts}.json")));
        if let Some(m) = a.merge.as_ref().filter(|m| m.exists()) {
            match read_utf8_sig(m).ok().and_then(|s| serde_json::from_str(&s).ok()) {
                Some(v) => digest = Some(v),
                None => {
                    eprintln!("ERROR: --merge 파일을 JSON 으로 읽을 수 없음: {}", m.display());
                    return ExitCode::from(2);
                }
            }
        }
    }

    let (rec, resp) = if a.chunked || est_tokens(&text) > 64000 {
        run_chunked(&p, &text, mode, &out, digest.as_ref(), a.turn)
    } else {
        let (r, resp) = run(&p, &text, mode, &out, digest.as_ref(), a.turn);
        (Some(r), resp)
    };
    let Some(rec) = rec else {
        api_error(&resp);
        return ExitCode::from(3);
    };

    if a.selftest {
        let req = ["schema", "mode", "intent", "root_cause", "artifacts", "decisions", "open", "probe", "emulated"];
        let missing: Vec<&str> = req.iter().copied().filter(|k| rec.get(k).is_none()).collect();
        let bad: Vec<&str> = rec["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|x| x.get("anchor").and_then(Value::as_str).is_none_or(str::is_empty))
            .filter_map(|x| x.get("path").and_then(Value::as_str))
            .collect();
        if !missing.is_empty() || !bad.is_empty() {
            eprintln!("SELFTEST FAIL: {missing:?} {bad:?}");
            return ExitCode::from(2);
        }
        println!("SELFTEST OK -> {}", out.display());
        println!("{}", serde_json::to_string_pretty(&rec).unwrap().chars().take(800).collect::<String>());
        return ExitCode::SUCCESS;
    }

    let nt = est_tokens(&text);
    let b = rec.get("budget");
    let mt = b
        .and_then(|b| b.get("record_tokens"))
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or_else(|| est_tokens(&serde_json::to_string(&rec).unwrap()));
    let over = b.and_then(|b| b.get("over")).and_then(Value::as_bool).unwrap_or(false);
    println!(
        "JACC: {nt}tok -> {mt}tok ({:.1}%) | mode={mode} | probe={}/{} | budget={}",
        100.0 * mt as f64 / nt.max(1) as f64,
        rec["probe"]["content"].as_str().unwrap_or(""),
        rec["probe"]["artifact"].as_str().unwrap_or(""),
        if over { "over" } else { "ok" }
    );
    println!("RECORD: {}", out.display());
    if resp.get("error").is_some() {
        api_error(&resp);
        return ExitCode::from(3);
    }
    ExitCode::SUCCESS
}
