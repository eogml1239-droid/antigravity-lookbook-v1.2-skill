//! 레코드 조립·예산 절삭·병합. 레코드는 Python 과 같은 키 순서를 유지하는 JSON 값이다.

use crate::api::Sigs;
use crate::heur::*;
use crate::util::*;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const SEC_LIMITS: [(&str, f64, usize); 4] = [("intent", 1.5, 1), ("cause", 1.0, 2), ("decision", 1.5, 6), ("next", 1.5, 2)];

fn limits(sec: &str) -> (f64, usize) {
    SEC_LIMITS.iter().find(|(k, _, _)| *k == sec).map(|(_, t, c)| (*t, *c)).unwrap()
}

struct Ctx<'a> {
    mode: &'a str,
    sigs: &'a Sigs,
    marker_threshold: f64,
    red: &'a HashSet<String>,
    scored: &'a [Scored],
    by_id: HashMap<&'a str, &'a Scored>,
    by_text: HashMap<&'a str, &'a str>,
    umap: HashMap<&'a str, &'a str>,
}

impl<'a> Ctx<'a> {
    fn sc(&self, key: &str, default: f64) -> f64 {
        self.sigs.get(key).map_or(default, |s| s.score)
    }

    fn gate(&self, present_key: &str) -> bool {
        // api: Jev noul 이 0.3 이하이면 섹션을 비운다. sim: 단위 점수만으로 판단.
        self.mode == "sim" || self.sc(present_key, 1.0) > 0.3
    }

    fn item(&self, s: &Scored, key: &str, present_key: &str, extra: Option<(&str, &str)>) -> Map<String, Value> {
        let mut it = Map::new();
        it.insert("text".into(), json!(s.text));
        it.insert("unit".into(), json!(s.id));
        let mut conf = 0.95f64.min(0.45 + 0.15 * s.get(key));
        if self.mode == "sim" {
            it.insert("band".into(), json!(band_of(conf)));
        } else {
            conf = self.sc(present_key, conf);
            it.insert("noul".into(), json!(round_n(conf, 2)));
        }
        if conf < self.marker_threshold {
            it.insert("marker".into(), json!("[미확정]"));
        }
        if let Some((k, v)) = extra {
            it.insert(k.into(), json!(v));
        }
        it
    }

    fn api_choice(&self, key: &str) -> Option<&'a str> {
        let v = self.sigs.get(key)?;
        let val = v.value.as_str()?;
        if self.mode != "sim" && self.umap.contains_key(val) && !self.red.contains(val) && v.score >= 0.6 {
            // 반복 발화면 마지막 등장 id 로 맞춘다
            let text = self.umap[val];
            return Some(self.by_text.get(text).copied().unwrap_or(self.umap.get_key_value(val).unwrap().0));
        }
        None
    }

    fn take(
        &self,
        used: &mut HashSet<String>,
        sec_key: &str,
        present_key: &str,
        choice_key: &str,
        prefer: &str,
        out: &mut Vec<Map<String, Value>>,
        extra_fn: Option<&dyn Fn(&Scored) -> (&'static str, &'static str)>,
    ) {
        if !self.gate(present_key) {
            return;
        }
        let (thr, cap) = limits(sec_key);
        let mut picks: Vec<&Scored> = pick_top(self.scored, sec_key, thr, cap, used, prefer);
        if let Some(ch) = self.api_choice(choice_key) {
            if !picks.iter().any(|p| p.id == ch) && self.by_id.contains_key(ch) && !used.contains(ch) {
                let mut np = vec![self.by_id[ch]];
                np.extend(picks.iter().take(cap.saturating_sub(1)).copied());
                picks = np;
            }
        }
        for s in picks {
            used.insert(s.id.clone());
            out.push(self.item(s, sec_key, present_key, extra_fn.map(|f| f(s))));
        }
    }
}

fn json_str(m: &Map<String, Value>, k: &str) -> String {
    m.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

#[allow(clippy::too_many_arguments)]
pub fn assemble(
    p: &Paths,
    units: &[Unit],
    cands: &Cands,
    sigs: &Sigs,
    mode: &str,
    ledger_from: Option<&str>,
    turn: i64,
) -> Value {
    let umap: HashMap<&str, &str> = units.iter().map(|u| (u.id.as_str(), u.text.as_str())).collect();
    let sc = |key: &str, default: f64| sigs.get(key).map_or(default, |s| s.score);

    let secret_score = |uid: &str, text: &str| -> f64 {
        let rx = if RE_SECRET.is_match(text).unwrap_or(false) { 0.9 } else { 0.05 };
        for k in [format!("contains_secret__{uid}"), format!("secret__{uid}")] {
            if let Some(s) = sigs.get(&k) {
                return s.score.max(rx); // 정규식에 걸리면 API 점수와 무관하게 가린다
            }
        }
        rx
    };

    let ambiguity = sc("ambiguity", 0.0);
    let marker_threshold = if ambiguity >= 1.0 { 0.8 } else { 0.7 };
    let art_threshold = if ambiguity >= 1.0 { 0.2 } else { 0.3 };

    let redacted: Vec<String> = units.iter().filter(|u| secret_score(&u.id, &u.text) >= 0.3).map(|u| u.id.clone()).collect();
    let red: HashSet<String> = redacted.iter().cloned().collect();

    let scored: Vec<Scored> = unit_scores(units).into_iter().filter(|s| !red.contains(&s.id)).collect();
    let by_id: HashMap<&str, &Scored> = scored.iter().map(|s| (s.id.as_str(), s)).collect();
    let by_text: HashMap<&str, &str> = scored.iter().map(|s| (s.text.as_str(), s.id.as_str())).collect();
    let ctx = Ctx { mode, sigs, marker_threshold, red: &red, scored: &scored, by_id, by_text, umap };

    let mut used: HashSet<String> = HashSet::new();
    let mut intent = Vec::new();
    ctx.take(&mut used, "intent", "intent_present", "intent_unit", "earliest", &mut intent, None);
    if intent.is_empty() && ctx.gate("intent_present") {
        // 의도는 비우지 않는다: 임계값 미만이라도 가장 이른 요청 발화를 [미확정]으로 남긴다
        for s in pick_top(&scored, "intent", 0.5, 1, &used, "earliest") {
            used.insert(s.id.clone());
            let mut it = ctx.item(s, "intent", "intent_present", None);
            it.insert("marker".into(), json!("[미확정]"));
            intent.push(it);
        }
    }

    let hyp_api = sc("cause_is_hypothesis", -1.0);
    let mut root_cause = Vec::new();
    let cause_state = |s: &Scored| -> (&'static str, &'static str) {
        let hyp = if hyp_api >= 0.0 { hyp_api >= 0.7 } else { s.hyp >= 1.0 };
        ("state", if hyp { "hypothesis" } else { "confirmed" })
    };
    ctx.take(&mut used, "cause", "cause_present", "cause_unit", "score", &mut root_cause, Some(&cause_state));

    let mut decs = Vec::new();
    let scope = |_: &Scored| -> (&'static str, &'static str) { ("scope", "unclear") };
    ctx.take(&mut used, "decision", "decision_present", "decision_unit", "score", &mut decs, Some(&scope));

    // 번복(말고/대신/instead/scratch that…) 결정이 앞선 결정과 내용 토큰을 공유하면 앞선 것을 superseded 로 옮긴다
    let mut live: Vec<Map<String, Value>> = Vec::new();
    let mut superseded: Vec<Value> = Vec::new();
    for d in decs {
        let revoke = ctx.by_id.get(json_str(&d, "unit").as_str()).is_some_and(|s| s.revoke);
        if revoke {
            let toks = content_tokens(&json_str(&d, "text"));
            let mut keep = Vec::new();
            for old in live {
                if !toks.is_disjoint(&content_tokens(&json_str(&old, "text"))) {
                    superseded.push(json!({"text": json_str(&old, "text"), "unit": json_str(&old, "unit"), "superseded_by": json_str(&d, "unit")}));
                } else {
                    keep.push(old);
                }
            }
            live = keep;
        }
        live.push(d);
    }
    let decisions = live;

    let mut next_actions = Vec::new();
    ctx.take(&mut used, "next", "next_action_present", "next_action_unit", "latest", &mut next_actions, None);

    // 아티팩트: 완료형 동작이 붙은 경로만. 단순 언급은 제외(API 가 0.7 이상으로 의존한다고 하면 포함).
    let mut parked: Vec<String> = Vec::new();
    let mut artifacts: Vec<Map<String, Value>> = Vec::new();
    for path in &cands.paths {
        let srcs: Vec<&Unit> = units.iter().filter(|u| u.text.contains(path.as_str()) && !red.contains(&u.id)).collect();
        let mut kinds: Vec<&str> = Vec::new();
        let mut ev: Option<(&str, &Unit)> = None;
        let mut weak_only = true;
        for u in &srcs {
            let (ks, weak) = path_kinds(&u.text, path);
            if !ks.is_empty() && !weak {
                weak_only = false;
            }
            if !ks.is_empty() {
                kinds.extend(ks.iter().copied());
                let best_k = best_kind(&ks).unwrap();
                if ev.is_none_or(|(k, _)| change_rank(best_k) >= change_rank(k)) {
                    ev = Some((best_k, u));
                }
            }
        }
        let api_s = sc(&format!("path_is_artifact__{path}"), -1.0);
        let rule: f64 = if kinds.is_empty() { 0.2 } else if weak_only { 0.6 } else { 0.85 };
        let score = if mode == "sim" || api_s < 0.0 {
            rule
        } else if !kinds.is_empty() && !weak_only {
            rule.max(api_s) // 완료형 동작이 원문에 있으면 API 점수가 낮아도 포함
        } else if !kinds.is_empty() {
            if api_s >= 0.5 { rule.max(api_s) } else { rule.min(api_s) }
        } else {
            api_s
        };
        if score < art_threshold || (kinds.is_empty() && score < 0.7) || (!kinds.is_empty() && weak_only && score < 0.5) {
            if !parked.contains(path) {
                parked.push(path.clone());
            }
            continue;
        }
        let qid = format!("artifact_change__{}", &md5_hex(path)[..8]);
        let api_kind = sigs.get(&qid);
        let kind: String = match api_kind {
            Some(s) if s.value.as_str().is_some_and(|k| change_rank(k) > 0)
                && s.score >= 0.8
                && (kinds.is_empty() || weak_only) =>
            {
                s.value.as_str().unwrap().to_string()
            }
            _ => best_kind(&kinds).unwrap_or("mentioned_only").to_string(),
        };
        let unit_id = match (&ev, srcs.first()) {
            (Some((_, u)), _) => u.id.clone(),
            (None, Some(u)) => u.id.clone(),
            _ => String::new(),
        };
        let mut art = Map::new();
        art.insert("path".into(), json!(path));
        art.insert("change".into(), json!(kind));
        art.insert("unit".into(), json!(unit_id));
        art.insert("anchor".into(), json!(&sha1_hex(path)[..12]));
        if let Some((_, u)) = ev {
            art.insert("evidence".into(), json!([{"unit": u.id, "text": u.text}]));
        }
        if score < marker_threshold {
            art.insert("marker".into(), json!("[미확정]"));
        }
        if mode == "sim" {
            art.insert("band".into(), json!(band_of(score)));
        } else {
            art.insert("confidence".into(), json!(round_n(score, 2)));
        }
        artifacts.push(art);
    }
    artifacts.sort_by_key(|a| -change_rank(a.get("change").and_then(Value::as_str).unwrap_or("")));

    // parked: 임계값 근처에서 탈락한 후보(재승격용) — 전체 단위 목록이 아니다
    for s in &scored {
        if used.contains(&s.id) {
            continue;
        }
        if s.intent.max(s.cause).max(s.decision).max(s.next) >= 1.0 {
            parked.push(s.id.clone());
        }
    }
    parked.truncate(20);

    let last = ledger_last(p).unwrap_or_default();
    let wrap = |v: Vec<Map<String, Value>>| Value::Array(v.into_iter().map(Value::Object).collect());
    json!({
        "schema": "jacc/1",
        "mode": mode,
        "compressed_at": {"turn": turn, "unit_count": units.len(), "event_range": [ledger_from.unwrap_or(""), last.clone()]},
        "intent": wrap(intent),
        "intent_history": [],
        "root_cause": wrap(root_cause),
        "artifacts": wrap(artifacts),
        "decisions": wrap(decisions),
        "open": {"next_actions": wrap(next_actions), "blocked_on_user": sc("blocked_on_user", 0.0) >= 0.7, "questions": []},
        "misc": [],
        "redactions": redacted,
        "parked": parked,
        "superseded": superseded,
        "probe": {"content": "", "artifact": ""},
        "ledger_pointer": {"file": "ledger.jsonl", "last": last},
        "emulated": mode == "sim",
    })
}

fn is_nonempty_arr(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

pub fn probe_record(rec: &mut Value, ambiguity: f64) {
    let arts = rec["artifacts"].as_array().cloned().unwrap_or_default();
    let have_content = is_nonempty_arr(rec.get("intent"))
        || !arts.is_empty()
        || is_nonempty_arr(rec.get("decisions"))
        || is_nonempty_arr(rec["open"].get("next_actions"));
    let truthy = |a: &Value, k: &str| a.get(k).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let have_art = arts.iter().all(|a| truthy(a, "path") && truthy(a, "change"));
    let mut content = if have_content { "high" } else { "low" };
    if have_content && !is_nonempty_arr(rec.get("decisions")) && !is_nonempty_arr(rec["open"].get("next_actions")) {
        content = "mid";
    }
    if ambiguity >= 1.0 && content == "high" {
        content = "mid";
    }
    let art = if have_art { "high" } else if !arts.is_empty() { "mid" } else { "high" };
    rec["probe"]["content"] = json!(content);
    rec["probe"]["artifact"] = json!(art);
}

pub fn slim(rec: &mut Value) {
    if let Value::Object(m) = rec {
        for k in ["intent_history", "misc", "redactions", "parked", "superseded", "trimmed"] {
            if m.get(k).and_then(Value::as_array).is_some_and(Vec::is_empty) {
                m.shift_remove(k);
            }
        }
        if let Some(Value::Array(arts)) = m.get_mut("artifacts") {
            for a in arts {
                if let Value::Object(am) = a {
                    if am.get("evidence").is_some_and(|e| e.as_array().is_some_and(Vec::is_empty) || e.is_null()) {
                        am.shift_remove("evidence");
                    }
                    if am.get("unit").and_then(Value::as_str).is_some_and(str::is_empty) {
                        am.shift_remove("unit");
                    }
                }
            }
        }
        if let Some(Value::Object(o)) = m.get_mut("open") {
            if !o.get("questions").is_some_and(|q| q.as_array().is_some_and(|a| !a.is_empty())) {
                o.shift_remove("questions");
            }
        }
    }
}

fn size_of(r: &Value) -> usize {
    est_tokens(&serde_json::to_string(r).unwrap())
}

fn list_mut<'a>(rec: &'a mut Value, path: &[&str]) -> Option<&'a mut Vec<Value>> {
    let mut cur = rec;
    for k in path {
        cur = cur.get_mut(*k)?;
    }
    cur.as_array_mut()
}

const LISTS: [&[&str]; 4] = [&["open", "next_actions"], &["decisions"], &["root_cause"], &["artifacts"]];

fn drop_one(rec: &mut Value) -> bool {
    // 1) 읽기만 한 아티팩트
    if let Some(arts) = list_mut(rec, &["artifacts"]) {
        if arts.len() > 1 {
            if let Some(i) = arts.iter().rposition(|a| a.get("change").and_then(Value::as_str) == Some("read")) {
                arts.remove(i);
                return true;
            }
        }
        // 2) 근거 문장
        for a in arts.iter_mut().rev() {
            if a.get("evidence").is_some_and(|e| match e {
                Value::Array(x) => !x.is_empty(),
                Value::Null => false,
                _ => true,
            }) {
                if let Value::Object(m) = a {
                    m.shift_remove("evidence");
                }
                return true;
            }
        }
    }
    // 3) 각 섹션의 꼬리 (next_actions, decisions, root_cause, artifacts)
    for path in LISTS {
        if let Some(l) = list_mut(rec, path) {
            if l.len() > 1 {
                l.pop();
                return true;
            }
        }
    }
    // 4) 각 섹션의 마지막 1개 (artifacts, next_actions, root_cause, decisions)
    for path in [LISTS[3], LISTS[0], LISTS[2], LISTS[1]] {
        if let Some(l) = list_mut(rec, path) {
            if !l.is_empty() {
                l.pop();
                return true;
            }
        }
    }
    false
}

/// 예산 초과 시 덜 중요한 것부터 한 항목씩 뺀다. intent 와 redactions 는 건드리지 않는다.
pub fn prune_to_budget(rec: &mut Value, budget_tok: usize) {
    slim(rec);
    for k in ["misc", "parked", "trimmed", "intent_history", "superseded"] {
        if size_of(rec) <= budget_tok {
            return;
        }
        if let Value::Object(m) = rec {
            m.shift_remove(k);
        }
    }
    while size_of(rec) > budget_tok && drop_one(rec) {}
}

pub fn enforce_budget(rec: &mut Value, budget_tok: usize) {
    rec["budget"] = json!({"record_tokens": size_of(rec) + budget_tok, "budget_tokens": budget_tok, "over": false});
    prune_to_budget(rec, budget_tok);
    let tokens = size_of(rec);
    rec["budget"]["record_tokens"] = json!(tokens);
    rec["budget"]["over"] = json!(tokens > budget_tok);
    let tokens = size_of(rec);
    rec["budget"]["record_tokens"] = json!(tokens);
}

fn arr(v: &Value, key: &str) -> Vec<Value> {
    v.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn dedup<F: Fn(&Value) -> String>(items: Vec<Value>, key_fn: F) -> Vec<Value> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|it| seen.insert(key_fn(it))).collect()
}

fn text_key(x: &Value) -> String {
    x.get("text").and_then(Value::as_str).unwrap_or("").to_string()
}

fn concat(mut a: Vec<Value>, b: Vec<Value>) -> Vec<Value> {
    a.extend(b);
    a
}

pub fn merge_records(old: &Value, new: &Value) -> Value {
    let mut merged = new.clone();
    let m = merged.as_object_mut().expect("record must be an object");

    m.insert("intent".into(), json!(dedup(concat(arr(old, "intent"), arr(new, "intent")), text_key)));
    m.insert("root_cause".into(), json!(dedup(concat(arr(old, "root_cause"), arr(new, "root_cause")), text_key)));
    m.insert("decisions".into(), json!(dedup(concat(arr(old, "decisions"), arr(new, "decisions")), text_key)));
    m.insert(
        "artifacts".into(),
        json!(dedup(concat(arr(old, "artifacts"), arr(new, "artifacts")), |x| {
            let g = |k: &str| x.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            format!("{}\u{0}{}", g("path"), g("change"))
        })),
    );

    let (oo, no) = (old.get("open").cloned().unwrap_or(json!({})), new.get("open").cloned().unwrap_or(json!({})));
    let flag = |o: &Value| o.get("blocked_on_user").and_then(Value::as_bool).unwrap_or(false);
    m.insert(
        "open".into(),
        json!({
            "next_actions": dedup(concat(arr(&oo, "next_actions"), arr(&no, "next_actions")), text_key),
            "blocked_on_user": flag(&oo) || flag(&no),
            "questions": concat(arr(&oo, "questions"), arr(&no, "questions")),
        }),
    );

    let mut history = arr(old, "intent_history");
    if is_nonempty_arr(new.get("intent")) {
        history = concat(arr(old, "intent"), history);
    }
    if !history.is_empty() {
        m.insert("intent_history".into(), json!(dedup(history, text_key)));
    }
    merged
}
