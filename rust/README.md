# jacc (Rust)

`scripts/jacc.py`(JACC Verbatim 컨텍스트 압축 엔진)의 Rust 포팅입니다. 같은 입력에 대해 **Python 과 키 순서까지 동일한 JSON 레코드**를 만듭니다
(sim 모드·API 캐시 모드·`--chunked`·`--merge`·`--stats` 로 대조 검증).

```bash
cargo build --release            # → target/release/jacc
./target/release/jacc --selftest
./target/release/jacc --input window.md [--mode api|sim] [--chunked] [--merge prev.json] [--turn N]
./target/release/jacc --stats
```

- `TYPESAFE_API_KEY` 가 있으면 api 모드, 없으면 sim 모드(휴리스틱만, 0토큰).
- 데이터 디렉터리(`records/`, `cache/`, `ledger.jsonl`, `stats.jsonl`)는 `JACC_BASE`, 없으면 **현재 작업 디렉터리**.
  (Python 은 스크립트 폴더였으므로, 기존 데이터를 이어 쓰려면 `scripts/` 에서 실행하거나 `JACC_BASE=scripts` 지정.) 캐시 키가 같아 Python 캐시도 공유됩니다.
- 종료 코드: 0 성공 · 2 인자/셀프테스트 오류 · 3 API 오류 (Python 과 동일).

| 모듈 | 역할 (Python 대응) |
|---|---|
| `heur.rs` | 발화 분할, 가중 점수, 후보·sim 신호 (`split_units`, `unit_scores`, `sim_signals` …) |
| `api.rs` | 질문 생성, 응답 정규화, 캐시, HTTP (`build_questions`, `normalize`, `call_jev`) |
| `record.rs` | 레코드 조립, 예산 절삭, 병합 (`assemble`, `enforce_budget`, `merge_records`) |
| `run.rs` | `run`, 4스레드 `run_chunked`, 통계 |
| `util.rs` | Python 호환 `json.dumps`, 해시, ledger |

정규식은 룩비하인드가 필요해 `fancy-regex` 를 씁니다. 테스트: `cargo test`.
알려진 차이: `JACC_BASE` 기본값(위), HTTP 클라이언트(`ureq`).
