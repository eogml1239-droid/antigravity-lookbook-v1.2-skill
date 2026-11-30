//! Jev API: 질문 생성, 응답 정규화, 디스크 캐시, HTTP 호출.

use crate::heur::*;
use crate::util::*;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::time::Duration;

pub const CHOICE_TOP: usize = 8;

/// 신호 하나: 점수(0~1)와 값(불리언/선택지/숫자).
#[derive(Clone, Debug)]
pub struct Signal {
    pub score: f64,
    pub value: Value,
}

pub type Sigs = IndexMap<String, Signal>;

pub fn build_questions(state: &Value, cands: &Cands, units: &[Unit]) -> Value {
    let _ = state;
    let idx: HashMap<&str, usize> = units.iter().enumerate().map(|(i, u)| (u.id.as_str(), i)).collect();
    let scored: Vec<Scored> = unit_scores(units)
        .into_iter()
        .filter(|x| !RE_SECRET.is_match(&x.text).unwrap_or(false))
        .collect();

    let crit = |key: &str| -> Map<String, Value> {
        let mut top: Vec<&Scored> = scored.iter().filter(|x| x.get(key) > 0.0).collect();
        top.sort_by(|a, b| {
            b.get(key)
                .partial_cmp(&a.get(key))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.pos.partial_cmp(&a.pos).unwrap_or(std::cmp::Ordering::Equal))
        });
        top.truncate(CHOICE_TOP);
        top.sort_by(|a, b| a.pos.partial_cmp(&b.pos).unwrap_or(std::cmp::Ordering::Equal));
        top.iter().map(|x| (x.id.clone(), json!(format!("`units[{}]`", idx[x.id.as_str()])))).collect()
    };

    let noul = |question: &str, extra: Value| -> Value {
        let mut ins = Map::new();
        ins.insert("question".into(), json!(question));
        if let Value::Object(m) = extra {
            ins.extend(m);
        }
        json!({"type": "noul", "instructions": Value::Object(ins)})
    };
    let inspect = || json!({"inspect": "`units`"});

    let mut q = Map::new();
    q.insert("ambiguity".into(), json!({
        "type": "score",
        "instructions": {"question": "How ambiguous is `units` for extracting intent, cause, artifacts, and decisions?", "inspect": "`units`"},
        "criteria": ["Clear and explicit", "Moderately ambiguous", "Very ambiguous or contradictory"]
    }));
    q.insert("intent_present".into(), noul("Do `units` state an explicit goal of what the user wants to accomplish?", inspect()));
    q.insert("intent_superseded".into(), noul("Do `units` replace the goal recorded in `digest`?", json!({"compare": ["`units`", "`digest`"]})));
    q.insert("cause_present".into(), noul("Do `units` identify a cause for the problem being worked on?", inspect()));
    q.insert("cause_is_hypothesis".into(), noul("Is the stated cause a hypothesis rather than a confirmed finding?", inspect()));
    q.insert("decision_present".into(), noul("Do `units` record a choice that changes future behavior?", inspect()));
    q.insert("next_action_present".into(), noul("Do `units` state a concrete next action?", inspect()));
    q.insert("blocked_on_user".into(), noul("Does the work depend on an answer only the user can give?", inspect()));
    q.insert("open_question".into(), noul("Do `units` leave a question unanswered?", inspect()));
    q.insert("off_schema".into(), noul("Does any high-scoring unit fit none of intent/cause/artifact/decision/next-action?", inspect()));

    for (qid, key, ask) in [
        ("intent_unit", "intent", "Which unit states the current intent?"),
        ("cause_unit", "cause", "Which unit states the root cause?"),
        ("decision_unit", "decision", "Which unit records the most important decision?"),
        ("next_action_unit", "next", "Which unit states the next action?"),
    ] {
        let c = crit(key);
        if c.len() >= 2 {
            q.insert(qid.into(), json!({"type": "choice", "instructions": ask, "criteria": Value::Object(c)}));
        }
    }

    for (i, u) in units.iter().enumerate().filter(|(_, u)| RE_SECRET_HINT.is_match(&u.text).unwrap_or(false)).take(40) {
        q.insert(
            format!("contains_secret__{}", u.id),
            json!({"type": "noul", "instructions": {"question": format!("Does `units[{i}]` contain a password, API key, token, or personal identifier?")}}),
        );
    }
    for p in &cands.paths {
        q.insert(format!("path_is_artifact__{p}"), json!({
            "type": "noul",
            "instructions": {
                "question": format!("Do `units` depend on the artifact `{p}`?"),
                "inspect": "`units`",
                "focus": "True only if the path is read, written, or depended on — not merely mentioned."
            }
        }));
        q.insert(format!("artifact_change__{}", &md5_hex(p)[..8]), json!({
            "type": "choice",
            "instructions": {"question": format!("What happened to the artifact `{p}` in `units`?"), "inspect": "`units`"},
            "criteria": {"read": "Only opened or read.", "created": "Newly created.",
                         "modified": "Edited or changed.", "deleted": "Removed.",
                         "failed": "Attempted and failed.", "mentioned_only": "Named without action."}
        }));
    }
    Value::Object(q)
}

fn to_f64(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(b) => *b as i64 as f64,
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// API 응답 → 신호 표. (Python `normalize` 에서 `_emulated` 는 호출부가 버리므로 생략)
pub fn normalize(resp: &Value) -> Sigs {
    let mut out = Sigs::new();
    let Some(answers) = resp.get("answers").and_then(Value::as_object) else { return out };
    for (k, v) in answers {
        match v {
            Value::Object(o) => {
                if let Some(n) = o.get("noul") {
                    let s = to_f64(n);
                    out.insert(k.clone(), Signal { score: s, value: json!(s >= 0.5) });
                } else if let Some(c) = o.get("choice") {
                    out.insert(k.clone(), Signal { score: o.get("confidence").map_or(0.5, to_f64), value: c.clone() });
                } else if let Some(sv) = o.get("score") {
                    let score = if k == "ambiguity" { to_f64(sv) } else { o.get("confidence").map_or(0.5, to_f64) };
                    out.insert(k.clone(), Signal { score, value: sv.clone() });
                }
            }
            Value::Number(n) => {
                let f = n.as_f64().unwrap_or(0.0);
                out.insert(k.clone(), Signal { score: f, value: json!(f >= 0.5) });
            }
            _ => {}
        }
    }
    out
}

pub fn cache_key(state: &Value, questions: &Value) -> String {
    let payload = json!({"state": state, "questions": questions});
    sha256_hex(&py_dumps(&payload, true))
}

pub fn load_cache(p: &Paths, key: &str) -> Option<Value> {
    let text = fs::read_to_string(p.cache.join(format!("{key}.json"))).ok()?;
    let resp: Value = serde_json::from_str(&text).ok()?;
    let ok = resp.as_object().is_some_and(|o| !o.contains_key("error") && o.get("answers").is_some_and(Value::is_object));
    ok.then_some(resp)
}

/// 임시 파일에 쓴 뒤 rename 하여 원자적으로 저장한다.
pub fn save_cache(p: &Paths, key: &str, resp: &Value) -> std::io::Result<()> {
    fs::create_dir_all(&p.cache)?;
    let tmp = p.cache.join(format!(".{key}.{}.tmp", std::process::id()));
    let res = fs::write(&tmp, py_dumps(resp, false)).and_then(|_| fs::rename(&tmp, p.cache.join(format!("{key}.json"))));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn emulated() -> Value {
    json!({"emulated": true, "model": "sim", "answers": {}, "usage": {"input_tokens": 0, "output_tokens": 0}})
}

pub fn call_jev(p: &Paths, state: &Value, questions: &Value, mode: &str, dry: bool) -> Value {
    if dry || mode == "sim" {
        return emulated();
    }
    let Some(key) = std::env::var(ENV_KEY).ok().filter(|k| !k.is_empty()) else { return emulated() };
    let ck = cache_key(state, questions);
    if let Some(mut cached) = load_cache(p, &ck) {
        eprintln!("CACHE HIT: {}", &ck[..8]);
        if let Value::Object(m) = &mut cached {
            m.insert("cache_hit".into(), json!(true));
        }
        return cached;
    }
    let body = serde_json::to_vec(&json!({"model": "jev-latest", "state": state, "questions": questions})).unwrap();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(90)))
        .http_status_as_error(false)
        .build()
        .into();
    let sent = agent
        .post(API_URL)
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .send(&body[..]);
    let mut resp = match sent {
        Ok(r) => r,
        Err(e) => return json!({"error": e.to_string()}),
    };
    let status = resp.status().as_u16();
    let text = match resp.body_mut().read_to_string() {
        Ok(t) => t,
        Err(e) => return json!({"error": e.to_string()}),
    };
    if status >= 400 {
        return json!({"error": status, "body": text.chars().take(500).collect::<String>()});
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => {
            let good = v.as_object().is_some_and(|o| !o.contains_key("error") && o.get("answers").is_some_and(Value::is_object));
            if good && save_cache(p, &ck, &v).is_err() {
                eprintln!("WARN: could not save Jev cache");
            }
            v
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}
