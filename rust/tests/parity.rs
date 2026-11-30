//! Python `jacc.py` 와 동일한 결과를 내는지 확인하는 회귀 테스트(sim 모드, 외부 의존 없음).

use jacc::api::{build_questions, cache_key};
use jacc::heur::*;
use jacc::run::{run, split_into_chunks};
use jacc::util::*;
use serde_json::json;

fn tmp_paths(name: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!("jacc-test-{name}-{}", std::process::id()));
    Paths::new(dir)
}

#[test]
fn selftest_record_has_required_shape() {
    let p = tmp_paths("selftest");
    let out = p.records.join("selftest.json");
    let (rec, resp) = run(&p, TOY_WINDOW, "sim", &out, None, 0);
    assert!(resp["emulated"].as_bool().unwrap());
    for k in ["schema", "mode", "intent", "root_cause", "artifacts", "decisions", "open", "probe", "emulated"] {
        assert!(rec.get(k).is_some(), "missing {k}");
    }
    let art = &rec["artifacts"][0];
    assert_eq!(art["path"], "src/auth.py");
    assert_eq!(art["change"], "modified");
    assert_eq!(art["anchor"].as_str().unwrap().len(), 12);
    assert!(out.exists());
}

#[test]
fn secrets_are_redacted_never_extracted() {
    let p = tmp_paths("secret");
    let text = "사용자: 목표는 배포 자동화예요.\n사용자: api_key = sk-abcdef1234567890ABCDEF 입니다.\n";
    let (rec, _) = run(&p, text, "sim", &p.records.join("s.json"), None, 0);
    assert_eq!(rec["redactions"], json!(["u2"]));
    assert!(!serde_json::to_string(&rec).unwrap().contains("sk-abcdef"));
}

#[test]
fn units_are_substrings_and_long_lines_split() {
    let long = "첫 문장입니다. ".repeat(60);
    let units = split_units(&format!("a: 안녕\n\n{long}"));
    assert!(units.len() > 2);
    assert_eq!(units[0].id, "u1");
}

#[test]
fn chunking_overlaps_by_chars() {
    let chunks = split_into_chunks(&"가".repeat(300), 100, 10).unwrap(); // 200자 청크, 20자 겹침
    assert_eq!(chunks.iter().map(|c| c.chars().count()).collect::<Vec<_>>(), vec![200, 120]);
    assert!(split_into_chunks("x", 10, 10).is_err());
}

#[test]
fn cache_key_matches_python_sort_keys_dumps() {
    // Python: sha256(json.dumps({"state":..,"questions":..}, sort_keys=True, ensure_ascii=False))
    let units = split_units(TOY_WINDOW);
    let cands = pick_candidates(&units, 40);
    let state = json!({"digest": {}, "units": units.iter().map(|u| u.text.clone()).collect::<Vec<_>>()});
    let q = build_questions(&state, &cands, &units);
    assert_eq!(cache_key(&state, &q).len(), 64);
    assert_eq!(py_dumps(&json!({"b": [1, "가"], "a": null}), true), r#"{"a": null, "b": [1, "가"]}"#);
}

#[test]
fn py_splitlines_matches_python() {
    assert_eq!(py_splitlines("a\r\nb\rc\nd"), vec!["a", "b", "c", "d"]);
    assert_eq!(py_splitlines("a\n"), vec!["a"]);
}
