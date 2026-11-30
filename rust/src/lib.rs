//! jacc — Jev-Anchored Context Compression (Rust port of `scripts/jacc.py`).
//!
//! 긴 대화/세션 윈도우에서 원문 스팬(verbatim)을 추출·판정·조립해 압축 레코드를 만든다.
//! `TYPESAFE_API_KEY` 가 없으면 sim 모드(휴리스틱만)로 동작한다.

pub mod api;
pub mod heur;
pub mod record;
pub mod run;
pub mod util;

pub use run::{run, run_chunked};
pub use util::{Paths, est_tokens};
