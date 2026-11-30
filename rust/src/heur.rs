//! 휴리스틱: 발화 분할, 단위별 가중 점수(한국어+영어), 후보 선별, 시뮬레이션 신호.

use crate::util::{py_splitlines, regex_split};
use fancy_regex::Regex;
use indexmap::IndexMap;
use std::collections::HashMap;
use std::sync::LazyLock;

fn rx(p: &str) -> Regex {
    Regex::new(p).unwrap_or_else(|e| panic!("bad regex {p}: {e}"))
}
fn rx_i(p: &str) -> Regex {
    rx(&format!("(?i){p}"))
}
fn is(re: &Regex, t: &str) -> bool {
    re.is_match(t).unwrap_or(false)
}

pub const TOY_WINDOW: &str = "사용자: src/auth.py 에서 토큰 만료 버그가 나요.\n\
어시스턴트: src/auth.py 44행을 수정했습니다. 예외 처리를 추가했습니다.\n\
사용자: 만료 검사를 미들웨어로 옮기는 걸로 하죠.\n\
어시스턴트: 테스트는 아직 작성하지 않았습니다.";

pub static RE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    rx(r"(?<![\w@])([A-Za-z0-9_\-./\\]*[A-Za-z0-9_\-]\.(?:py|pyi|ipynb|js|mjs|cjs|ts|tsx|jsx|vue|svelte|json|jsonl|md|ya?ml|toml|ini|cfg|conf|env|lock|sql|sh|bash|ps1|psm1|bat|cmd|go|rs|java|kt|kts|gradle|rb|php|cs|c|cc|cpp|hpp|h|swift|dart|scala|tf|proto|html?|css|scss|sass|less|csv|tsv|txt|xml|svg|ttf|otf|woff2?|png|jpe?g|gif|webp|pdf|xlsx?|docx?|pptx?|zip))\b")
});
pub static RE_ERR: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(\b[A-Z]{2,}[-_]\d{2,}\b|\bE\d{3,}\b|0x[0-9A-Fa-f]{4,})"));
pub static RE_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    rx_i(concat!(
        r"(sk-[A-Za-z0-9_\-]{16,}",
        r"|xox[abposr]-[A-Za-z0-9\-]{10,}",
        r"|gh[pousr]_[A-Za-z0-9]{20,}",
        r"|AKIA[0-9A-Z]{16}",
        r"|AIza[0-9A-Za-z_\-]{30,}",
        r"|eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{5,}",
        r"|-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"|Bearer\s+[A-Za-z0-9._\-]{16,}",
        r"|(?:password|passwd|pwd|비밀번호|비번|암호)\s*[:=]\s*\S+",
        r"|(?:api[_-]?key|access[_-]?key|secret|token|토큰)\s*[:=]\s*\S+",
        r"|[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}",
        r"|\b01[016789]-?\d{3,4}-?\d{4}\b",
        r"|\b\d{6}-[1-4]\d{6}\b",
        r"|\b(?:\d{4}[- ]){3}\d{4}\b)"
    ))
});
pub static RE_SECRET_HINT: LazyLock<Regex> = LazyLock::new(|| {
    rx_i(concat!(
        r"(\d{4,}|@|[:=]\s*\S{6,}|비번|비밀번호|암호|password|passwd|key|토큰|token|secret|계정|주민|카드|card|",
        r"연락처|전화|phone|주소|address|계좌|account)"
    ))
});

pub const KW_INTENT: &[&str] = &["하고 싶", "하려고", "하려는", "목표는", "해줘", "해 주세요", "만들", "고쳐", "수정해", "추가해", "원해", "필요해"];
pub const KW_CAUSE: &[&str] = &["때문", "왜냐", "원인", "버그", "오류", "에러", "실패", "안 됨", "안됨"];
pub const KW_HYP: &[&str] = &["아마", "것 같", "듯", "추정", "가설", "maybe", "probably"];
pub const KW_DECIDE: &[&str] = &["하자", "로 한다", "로 하죠", "하기로", "쓰기로", "결정", "채택", "로 정했", "하죠", "해주세요", "할까요"];
pub const KW_NEXT: &[&str] = &["todo", "다음", "남았", "아직", "추후", "이후", "해야", "예정"];
pub const KW_BLOCK: &[&str] = &["물어봐", "확인 필요", "정해 주", "알려 주", "결정해", "선택해"];
pub const KW_ART: &[&str] = &["읽었", "열었", "수정", "편집", "생성", "삭제", "추가했", "변경", "고쳤"];

pub const CHANGE_MAP: &[(&str, &[&str])] = &[
    ("deleted", &["삭제", "지웠", "removed", "deleted"]),
    ("failed", &["실패", "안 됨", "failed", "error"]),
    ("created", &["생성", "만들", "created", "added"]),
    ("modified", &["수정", "편집", "고쳤", "변경", "추가", "modified", "edited"]),
    ("read", &["읽었", "열었", "read", "opened"]),
    ("mentioned_only", &[]),
];
pub const CHANGE_PRIORITY: &[&str] = &["failed", "deleted", "modified", "created", "read", "mentioned_only"];

pub fn band_of(s: f64) -> &'static str {
    if s >= 0.7 {
        "high"
    } else if s <= 0.3 {
        "low"
    } else {
        "mid"
    }
}

/// 키워드 적중 개수(대소문자 무시).
pub fn hit(text: &str, kws: &[&str]) -> usize {
    let tl = text.to_lowercase();
    kws.iter().filter(|k| tl.contains(&k.to_lowercase())).count()
}

pub fn score_hits(text: &str, kws: &[&str], base: f64) -> f64 {
    score_hits_with(text, kws, base, 0.35, 0.95)
}

pub fn score_hits_with(text: &str, kws: &[&str], base: f64, step: f64, cap: f64) -> f64 {
    let n = hit(text, kws);
    if n > 0 { cap.min(base + step * n as f64) } else { base }
}

// ------------------------------------------------------------------ 발화 분할

pub const LINE_SPLIT_CHARS: usize = 300; // 한 줄이 이보다 길 때만 문장 단위로 쪼갠다

static RE_SENT: LazyLock<Regex> = LazyLock::new(|| rx(r"(?<=[.!?。？！])\s+"));

#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    pub id: String,
    pub text: String,
}

/// 발화(줄) 단위로 자른다. 긴 줄만 문장 단위로 쪼갠다. 모든 단위는 원문 부분 문자열이다.
pub fn split_units(text: &str) -> Vec<Unit> {
    let mut units = Vec::new();
    let mut n = 0;
    for raw in py_splitlines(text) {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = if line.chars().count() <= LINE_SPLIT_CHARS {
            vec![line]
        } else {
            regex_split(&RE_SENT, line)
        };
        for p in parts {
            let p = p.trim();
            if p.is_empty() {
                continue;
            }
            n += 1;
            units.push(Unit { id: format!("u{n}"), text: p.to_string() });
        }
    }
    units
}

// ------------------------------------------------------------------ 가중 점수 사전

type W = &'static [(&'static str, f64)];

const W_INTENT: W = &[
    ("하고 싶", 2.0), ("고치고 싶", 2.0), ("싶어요", 2.0), ("싶습니다", 2.0), ("싶어", 1.5), ("해결하고", 1.5),
    ("고쳐 주세요", 2.0), ("고쳐줘", 2.0), ("만들어 주세요", 2.0), ("만들어줘", 2.0), ("목표는", 2.0), ("목표:", 2.0),
    ("해줘", 1.0), ("해 주세요", 0.5), ("i want", 2.0), ("i'd like", 2.0), ("we need to", 1.5), ("please fix", 2.0),
    ("fix it", 1.5), ("goal is", 2.0), ("help me", 1.5), ("i need", 1.5),
];
const W_PROBLEM: W = &[
    ("문제", 1.0), ("버그", 1.0), ("에러", 1.0), ("오류", 1.0), ("안 바뀌", 1.0), ("멈추", 1.0), ("안 돼", 1.0),
    ("bug", 1.0), ("error", 1.0), ("fails", 1.0), ("broken", 1.0), ("loses", 1.0), ("실패", 1.0), ("느리", 1.0),
    ("깨", 1.0), ("timing out", 1.0), ("timeout", 1.0), ("slow", 1.0),
]; // 요청어와 함께 있을 때만 더한다
const W_CAUSE: W = &[
    ("원인", 2.0), ("때문", 2.0), ("이유는", 2.0), ("because", 2.0), ("root cause", 2.5), ("caused by", 2.0),
    ("due to", 2.0), ("the reason", 2.0), ("터지", 1.0), ("crash", 1.0), ("fails when", 1.0), ("버그", 0.3),
    ("오류", 0.3), ("에러", 0.3), ("bug", 0.3), ("error", 0.3),
];
const W_HYP: W = &[
    ("아마", 1.0), ("것 같", 1.0), ("듯", 0.5), ("추정", 1.0), ("가설", 1.0), ("것으로 보", 1.0), ("maybe", 1.0),
    ("probably", 1.0), ("likely", 1.0), ("might", 0.5), ("seems", 0.5), ("i think", 1.0),
];
const W_DECIDE: W = &[
    ("하기로", 2.0), ("기로 해", 2.0), ("기로 했", 2.0), ("로 하죠", 2.0), ("걸로 하죠", 2.0), ("걸로 해", 2.0),
    ("결정했", 2.0), ("결정:", 2.0), ("채택", 2.0), ("로 정했", 2.0), ("하자", 1.5), ("하죠", 1.5), ("로 해요", 1.5),
    ("말고", 1.5), ("대신", 1.5), ("let's", 2.0), ("we'll", 2.0), ("we will", 2.0), ("decided", 2.0), ("go with", 2.0),
    ("instead", 1.5), ("scratch that", 1.5), ("for now", 1.0), ("바꿔 주세요", 1.0),
];
const W_NEXT: W = &[
    ("다음 할 일", 2.5), ("다음에는", 2.0), ("남은 작업", 2.5), ("남은 일", 2.5), ("next step", 2.5), ("todo", 2.5),
    ("to do:", 2.5), ("remaining", 2.0), ("해야 합니다", 1.0), ("해야 해", 1.0), ("예정", 1.0), ("추후", 1.0),
    ("나중에", 0.5), ("next", 1.0),
];

/// v3: 단어 사전이 아니라 어미·문형(구조) 단서. (정규식, 가중치)
struct RxTable(Vec<(Regex, f64)>);
impl RxTable {
    fn new(items: &[(&str, f64)]) -> Self {
        // Python: re.search(rx, t, re.I | re.M)
        RxTable(items.iter().map(|(p, w)| (rx(&format!("(?im){p}")), *w)).collect())
    }
    fn score(&self, t: &str) -> f64 {
        self.0.iter().filter(|(r, _)| is(r, t)).map(|(_, w)| *w).sum()
    }
}

static RX_INTENT: LazyLock<RxTable> = LazyLock::new(|| {
    RxTable::new(&[
        (r"(아|어|여|해|꿔|워|와)야\s*(해|합|함|돼|됩|겠)", 1.5),
        (r"needs?\s+(to|fixing)\b", 1.5),
        (r"\b(can|could) you\b", 1.0),
        (r"\bkeeps?\s+\w+ing\b", 1.0),
        (r"\bplease\b", 0.5),
        (r"^\s*(목표|goal|요청|task)\s*[:：]", 2.0),
    ])
});
static RX_CAUSE: LazyLock<RxTable> = LazyLock::new(|| {
    RxTable::new(&[
        (r"(?<!에)서\s*(그렇|그런|생기|발생|실패|나|깨)", 2.0),
        (r"그래서", 1.5),
        (r"탓", 1.5),
        (r"(보니|확인 결과|살펴보니)", 1.0),
        (r"\bthat'?s (what|why)\b", 2.0),
        (r"\bwhich is why\b", 2.0),
        (r"\b(ignores?|falls? back|is missing|doesn'?t|does not|never)\b", 0.7),
        (r"\bso\b", 0.5),
        (r"\b(checked|looking at)\b", 0.5),
    ])
});
static RX_DECIDE: LazyLock<RxTable> = LazyLock::new(|| {
    RxTable::new(&[
        (r"(죠|시다|자|걸로|기로|기로 함|면 됩니다|면 돼요)\s*[.!]?\s*$", 2.0),
        (r"(걸로|기로|방향으로)", 1.0),
        (r"^\s*(user\s*[:：]\s*)?(ok(ay)?,?\s*)?(use|go|keep|hold off|don'?t|do not|no need|switch|drop|stick with|let'?s|skip|avoid)\b", 2.0),
    ])
});
static RX_NEXT: LazyLock<RxTable> = LazyLock::new(|| {
    RxTable::new(&[
        (r"(할 일|다음|todo|remaining|next)\s*[:：]", 2.5),
        (r"다음 단계", 2.5),
        (r"차례", 2.0),
        (r"(하|해|보|드리)겠습니다", 1.5),
        (r"^\s*(assistant\s*[:：]\s*)?will\b", 2.0),
        (r"\bwill\b", 0.7),
        (r"\b(going to|plan to)\b", 1.0),
    ])
});
static RX_GENERIC_PAST: LazyLock<Regex> =
    LazyLock::new(|| rx_i(r"((었|았|였|했|웠|꿨|뒀|됐)(습니다|어요|다|음)|완료|두었|\b[a-z]{3,}ed\b)"));

static RE_ROLE_USER: LazyLock<Regex> = LazyLock::new(|| rx_i(r"^\s*(사용자|유저|user|human|me)\s*[:：]"));
static RE_ROLE_AI: LazyLock<Regex> =
    LazyLock::new(|| rx_i(r"^\s*(어시스턴트|assistant|claude|ai|gemini|gpt|bot)\s*[:：]"));
static AFFIRM: LazyLock<Regex> = LazyLock::new(|| {
    rx_i(r"^\s*(?:어시스턴트|assistant|claude|ai)?\s*[:：]?\s*(네|예|좋습니다|알겠습니다|yes|sure|ok|okay)\b")
});
static RE_CLAUSE: LazyLock<Regex> = LazyLock::new(|| rx_i(r"\s*(?:,|;|，|\band\b|및|그리고)\s*"));
static RE_TRAIL_ADD: LazyLock<Regex> = LazyLock::new(|| rx(r"(^|\s)추가\s*$"));
static RE_ROLE_PREFIX: LazyLock<Regex> = LazyLock::new(|| rx(r"^\s*[^:：]{1,12}[:：]"));
static RE_TOKEN: LazyLock<Regex> = LazyLock::new(|| rx(r"[A-Za-z][A-Za-z0-9_\-]{2,}|[가-힣]{2,}"));

pub const REVOKE: &[&str] = &["말고", "대신", "취소", "바꿔", "instead", "scratch that", "actually", "never mind", "rather than"];
pub const PROPOSE: &[&str] = &["할까요", "shall we", "should we", "how about"];

/// (change, 완료형 패턴) — 요청형("추가해 주세요")은 잡지 않는다
const ACT_PATTERNS: &[(&str, &[&str])] = &[
    ("failed", &["실패", "failed", "error:", "could not", "couldn't"]),
    ("deleted", &["삭제했", "지웠", "deleted", "removed", "dropped"]),
    ("modified", &["수정했", "편집했", "고쳤", "변경했", "추가했", "바꿨", "반영했", "modified", "edited", "updated",
                   "changed", "fixed", "patched", "넣었", "바꿔 두", "고침", "수정 완료", "rewrote", "rewritten"]),
    ("created", &["생성했", "만들었", "작성했", "추가함", "추가 완료", "created", "added", "wrote"]),
    ("read", &["읽었", "읽어", "열었", "확인했", "살펴", "read ", "opened", "looked at", "inspected", "checked", "열어",
               "보니", "확인 결과", "looking at"]),
];

pub fn change_rank(kind: &str) -> i32 {
    match kind {
        "failed" => 5,
        "deleted" => 4,
        "modified" => 3,
        "created" => 2,
        "read" => 1,
        _ => 0,
    }
}

/// Python `max(ks, key=rank)` — 동률이면 먼저 나온 것.
pub fn best_kind<'a>(ks: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<&str> = None;
    for k in ks {
        if best.is_none_or(|b| change_rank(k) > change_rank(b)) {
            best = Some(k);
        }
    }
    best
}

pub fn role_of(t: &str) -> &'static str {
    if is(&RE_ROLE_USER, t) {
        "user"
    } else if is(&RE_ROLE_AI, t) {
        "ai"
    } else {
        "?"
    }
}

fn wscore(t: &str, table: W) -> f64 {
    let tl = t.to_lowercase();
    table.iter().filter(|(k, _)| tl.contains(k)).map(|(_, w)| *w).sum()
}

pub fn act_kinds(t: &str) -> Vec<&'static str> {
    let tl = t.to_lowercase();
    let mut ks: Vec<&'static str> = ACT_PATTERNS
        .iter()
        .filter(|(_, pats)| pats.iter().any(|p| tl.contains(p)))
        .map(|(n, _)| *n)
        .collect();
    if ks.is_empty() && is(&RE_TRAIL_ADD, t) {
        ks = vec!["created"];
    }
    ks
}

/// 경로가 든 절(쉼표·and·및 기준)의 동작을 먼저 본다. 없으면 발화 전체, 그래도 없으면 일반 과거형=modified(약함).
pub fn path_kinds(unit_text: &str, path: &str) -> (Vec<&'static str>, bool) {
    for cl in regex_split(&RE_CLAUSE, unit_text) {
        if cl.contains(path) {
            let ks = act_kinds(cl);
            if !ks.is_empty() {
                return (ks, false);
            }
        }
    }
    let ks = act_kinds(unit_text);
    if !ks.is_empty() {
        return (ks, false);
    }
    if is(&RX_GENERIC_PAST, unit_text) {
        return (vec!["modified"], true);
    }
    (vec![], false)
}

const STOP: &[&str] = &["user", "assistant", "the", "and", "for", "with", "that", "this", "사용자", "어시스턴트",
                        "그럼", "그리고", "now", "all", "jobs", "next"];

pub fn content_tokens(t: &str) -> std::collections::HashSet<String> {
    let stripped = match RE_ROLE_PREFIX.find(t) {
        Ok(Some(m)) => &t[m.end()..],
        _ => t,
    };
    RE_TOKEN
        .find_iter(stripped)
        .flatten()
        .map(|m| m.as_str().to_lowercase())
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect()
}

// ------------------------------------------------------------------ 단위 점수

#[derive(Clone, Debug)]
pub struct Scored {
    pub id: String,
    pub text: String,
    pub role: &'static str,
    pub pos: f64,
    pub intent: f64,
    pub cause: f64,
    pub hyp: f64,
    pub decision: f64,
    pub next: f64,
    pub revoke: bool,
}

impl Scored {
    pub fn get(&self, key: &str) -> f64 {
        match key {
            "intent" => self.intent,
            "cause" => self.cause,
            "hyp" => self.hyp,
            "decision" => self.decision,
            "next" => self.next,
            _ => 0.0,
        }
    }
}

/// 단위별 섹션 점수. 같은 텍스트가 반복되면 마지막 등장만 남긴다.
pub fn unit_scores(units: &[Unit]) -> Vec<Scored> {
    let mut last: HashMap<&str, usize> = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        last.insert(u.text.as_str(), i);
    }
    let n = units.len();
    let mut out = Vec::new();
    for (i, u) in units.iter().enumerate() {
        if last[u.text.as_str()] != i {
            continue;
        }
        let t = u.text.as_str();
        let r = role_of(t);
        let trimmed = t.trim_end();
        let q = trimmed.ends_with('?') || trimmed.ends_with('？');
        let tl = t.to_lowercase();

        let si = wscore(t, W_INTENT) + RX_INTENT.score(t);
        let intent = (si + if si != 0.0 { wscore(t, W_PROBLEM) } else { 0.0 }) * if r != "ai" { 1.0 } else { 0.2 };
        let cause = (wscore(t, W_CAUSE) + RX_CAUSE.score(t)) * if r == "user" { 0.4 } else { 1.0 };
        let hyp = wscore(t, W_HYP);
        let mut d = (wscore(t, W_DECIDE) + RX_DECIDE.score(t)) * if r != "ai" { 1.0 } else { 0.3 };
        if q {
            d = 0.0;
            if PROPOSE.iter().any(|p| tl.contains(p)) && i + 1 < n && is(&AFFIRM, &units[i + 1].text) {
                d = 2.0;
            }
        }
        let next = (wscore(t, W_NEXT) + RX_NEXT.score(t))
            * if r == "user" { 0.8 } else { 1.0 }
            * if q { 0.0 } else { 1.0 };
        out.push(Scored {
            id: u.id.clone(),
            text: t.to_string(),
            role: r,
            pos: i as f64 / (n.saturating_sub(1).max(1)) as f64,
            intent,
            cause,
            hyp,
            decision: d,
            next,
            revoke: REVOKE.iter().any(|k| tl.contains(k)),
        });
    }
    out
}

/// 섹션 후보 선택. `prefer`: "score"(위치순), "latest", "earliest".
pub fn pick_top<'a>(
    scored: &'a [Scored],
    key: &str,
    thr: f64,
    cap: usize,
    exclude: &std::collections::HashSet<String>,
    prefer: &str,
) -> Vec<&'a Scored> {
    let mut c: Vec<&Scored> = scored.iter().filter(|s| s.get(key) >= thr && !exclude.contains(&s.id)).collect();
    let cmp = |a: &f64, b: &f64| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal);
    match prefer {
        "latest" => c.sort_by(|a, b| cmp(&b.get(key), &a.get(key)).then(cmp(&b.pos, &a.pos))),
        "earliest" => c.sort_by(|a, b| cmp(&b.get(key), &a.get(key)).then(cmp(&a.pos, &b.pos))),
        _ => c.sort_by(|a, b| cmp(&a.pos, &b.pos)),
    }
    c.truncate(cap);
    c
}

#[derive(Clone, Debug, Default)]
pub struct Cands {
    pub paths: Vec<String>,
    pub errors: Vec<String>,
    pub artifact_units: Vec<String>,
    pub dropped: usize,
}

pub fn pick_candidates(units: &[Unit], limit: usize) -> Cands {
    let (mut paths, mut errs, mut arts) = (Vec::<String>::new(), Vec::<String>::new(), Vec::<String>::new());
    for u in units {
        for m in RE_PATH.captures_iter(&u.text).flatten() {
            let p = m.get(1).map(|g| g.as_str().to_string()).unwrap_or_default();
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        for m in RE_ERR.captures_iter(&u.text).flatten() {
            let e = m.get(1).map(|g| g.as_str().to_string()).unwrap_or_default();
            if !errs.contains(&e) {
                errs.push(e);
            }
        }
        if hit(&u.text, KW_ART) > 0 {
            arts.push(u.id.clone());
        }
    }
    let dropped = paths.len().saturating_sub(limit);
    paths.truncate(limit);
    errs.truncate(limit);
    arts.truncate(limit);
    Cands { paths, errors: errs, artifact_units: arts, dropped }
}

/// sim 모드 신호(API 호출 없이 점수만으로).
pub fn sim_signals(units: &[Unit], cands: &Cands, digest_nonempty: bool) -> IndexMap<String, f64> {
    let mut s = IndexMap::new();
    for u in units {
        s.insert(format!("secret__{}", u.id), if is(&RE_SECRET, &u.text) { 0.9 } else { 0.05 });
    }
    let all = units.iter().map(|u| u.text.as_str()).collect::<Vec<_>>().join(" ");
    s.insert("intent_present".into(), score_hits(&all, KW_INTENT, 0.1));
    s.insert(
        "intent_superseded".into(),
        if !digest_nonempty { 0.2 } else { score_hits(&all, &["대신", "말고", "취소", "바꿔"], 0.15) },
    );
    s.insert("cause_present".into(), score_hits(&all, KW_CAUSE, 0.1));
    s.insert("cause_is_hypothesis".into(), score_hits(&all, KW_HYP, 0.1));
    s.insert("decision_present".into(), score_hits(&all, KW_DECIDE, 0.1));
    s.insert("next_action_present".into(), score_hits(&all, KW_NEXT, 0.1));
    s.insert("blocked_on_user".into(), score_hits(&all, KW_BLOCK, 0.1));
    s.insert("open_question".into(), if all.contains('?') || all.contains("궁금") { 0.8 } else { 0.1 });
    s.insert("off_schema".into(), 0.1);
    s.insert("artifact_unlisted".into(), if cands.paths.is_empty() { 0.1 } else { 0.8 });
    for p in &cands.paths {
        s.insert(format!("path_is_artifact__{p}"), 0.85);
    }
    s
}

#[allow(dead_code)]
pub fn pick_unit_for(units: &[Unit], kws: &[&str]) -> (Option<String>, &'static str) {
    let (mut best, mut bestn) = (None, 0);
    for u in units {
        let n = hit(&u.text, kws);
        if n > bestn {
            best = Some(u.id.clone());
            bestn = n;
        }
    }
    match best {
        Some(b) => (Some(b), band_of(0.95f64.min(0.4 + 0.3 * bestn as f64))),
        None => (None, "low"),
    }
}

pub fn change_kind(t: &str) -> &'static str {
    let tl = t.to_lowercase();
    for (name, kws) in CHANGE_MAP {
        if kws.iter().any(|k| tl.contains(&k.to_lowercase())) {
            return name;
        }
    }
    "mentioned_only"
}

pub fn change_kind_units(texts: &[&str]) -> &'static str {
    let mut kinds = std::collections::HashSet::new();
    for t in texts {
        let tl = t.to_lowercase();
        for (name, kws) in CHANGE_MAP {
            if kws.iter().any(|k| tl.contains(&k.to_lowercase())) {
                kinds.insert(*name);
            }
        }
    }
    CHANGE_PRIORITY.iter().find(|p| kinds.contains(*p)).copied().unwrap_or("mentioned_only")
}
