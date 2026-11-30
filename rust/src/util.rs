//! 공용 유틸: Python `json.dumps` 호환 직렬화, 해시, 파일/장부(ledger) I/O.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MIN_SOURCE_TOKENS: usize = 2000; // 이하면 압축을 거부한다
pub const OVERHEAD_FLOOR: usize = 450; // 구조 바닥 실측(~700tok)을 감안한 허용 오버헤드
pub const BUDGET_RATIO: f64 = 0.10; // 예산 = OVERHEAD_FLOOR + 10% × 소스토큰
pub const ENV_KEY: &str = "TYPESAFE_API_KEY";
pub const API_URL: &str = "https://api.typesafe.ai/v1/systemone";

/// 보수적 추정. 한글은 len//3 보다 크게 잡힌다. (Python `len(text)//2` = 코드포인트 수 기준)
pub fn est_tokens(text: &str) -> usize {
    (text.chars().count() / 2).max(1)
}

/// 실행 시 쓰는 디렉터리 모음. `JACC_BASE` 환경변수, 없으면 현재 작업 디렉터리.
#[derive(Clone, Debug)]
pub struct Paths {
    pub base: PathBuf,
    pub records: PathBuf,
    pub cache: PathBuf,
    pub stats: PathBuf,
    pub ledger: PathBuf,
}

impl Paths {
    pub fn from_env() -> Self {
        let base = std::env::var_os("JACC_BASE")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        Self::new(base)
    }

    pub fn new(base: PathBuf) -> Self {
        Paths {
            records: base.join("records"),
            cache: base.join("cache"),
            stats: base.join("stats.jsonl"),
            ledger: base.join("ledger.jsonl"),
            base,
        }
    }

    pub fn ensure_dirs(&self) {
        let _ = fs::create_dir_all(&self.base);
        let _ = fs::create_dir_all(&self.records);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(s: &str) -> String {
    hex(Sha256::digest(s.as_bytes()).as_slice())
}

pub fn sha1_hex(s: &str) -> String {
    hex(sha1::Sha1::digest(s.as_bytes()).as_slice())
}

pub fn md5_hex(s: &str) -> String {
    hex(md5::Md5::digest(s.as_bytes()).as_slice())
}

/// Python `json.dumps(v, ensure_ascii=False[, sort_keys=True])` 와 같은 모양(", " / ": " 구분자).
pub fn py_dumps(v: &Value, sort_keys: bool) -> String {
    let mut out = String::new();
    py_dump_into(v, sort_keys, &mut out);
    out
}

fn py_dump_into(v: &Value, sort_keys: bool, out: &mut String) {
    match v {
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_dump_into(x, sort_keys, out);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = m.iter().collect();
            if sort_keys {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            for (i, (k, x)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&serde_json::to_string(k).unwrap());
                out.push_str(": ");
                py_dump_into(x, sort_keys, out);
            }
            out.push('}');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap()),
    }
}

/// 소수 둘째 자리 반올림(Python `round(x, 2)` 와 같이 정확한 십진 표현 기준).
pub fn round_n(x: f64, n: usize) -> f64 {
    format!("{x:.n$}").parse().unwrap_or(x)
}

pub fn now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

pub fn write_text(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, text)
}

pub fn write_json(path: &Path, obj: &Value) -> std::io::Result<()> {
    write_text(path, &(serde_json::to_string(obj).unwrap() + "\n"))
}

pub fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line.as_bytes())?;
    f.write_all(b"\n")
}

pub fn append_ledger(p: &Paths, kind: &str, reference: &str, meta: Option<Value>) -> String {
    p.ensure_dirs();
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let id = format!("e{ms}");
    let mut ev = Map::new();
    ev.insert("e".into(), json!(id));
    ev.insert("ts".into(), json!(now_iso()));
    ev.insert("kind".into(), json!(kind));
    ev.insert("ref".into(), json!(reference));
    if let Some(m) = meta {
        ev.insert("meta".into(), m);
    }
    let _ = append_line(&p.ledger, &py_dumps(&Value::Object(ev), false));
    id
}

pub fn ledger_last(p: &Paths) -> Option<String> {
    let text = fs::read_to_string(&p.ledger).ok()?;
    let last = text.lines().map(str::trim).filter(|l| !l.is_empty()).last()?;
    let v: Value = serde_json::from_str(last).ok()?;
    v.get("e")?.as_str().map(str::to_string)
}

/// Python `str.splitlines()` 와 같은 줄 경계(\n \r \r\n \v \f \x1c-\x1e \x85    ).
pub fn py_splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let is_break = matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if is_break {
            out.push(&text[start..i]);
            let mut next = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = it.peek() {
                    it.next();
                    next = j + 1;
                }
            }
            start = next;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `re.split` 대용: fancy-regex 에는 split 이 없어 직접 자른다.
pub fn regex_split<'a>(re: &fancy_regex::Regex, text: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut last = 0;
    for m in re.find_iter(text).flatten() {
        out.push(&text[last..m.start()]);
        last = m.end();
    }
    out.push(&text[last..]);
    out
}
