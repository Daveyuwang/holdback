//! Test-only harness for `bench/contributions.py`: the audit of each session with its events in order and with
//! event order removed. It runs only as an ignored test that names its input and output files in `HB_CONTRIB_IN`
//! and `HB_CONTRIB_OUT`:
//!
//!     cargo test --release -- --ignored --exact oversight::contrib::audit_order
//!
//! The order-free variant keeps every edit and check of a turn and their results, but places the turn's edits
//! before its checks, each kind in its original relative order: a reader that knows which events happened, not
//! when. Nothing here is reachable from the shipped binary.
use super::trace::SessionTrace;
use super::{ledger, load_session_and_repo, steer};
use serde_json::{Value, json};
use std::path::PathBuf;

fn order_free(trace: &SessionTrace) -> SessionTrace {
    let mut t = trace.clone();
    for turn in &mut t.turns {
        let mut step = 0;
        for e in &mut turn.edits {
            step += 1;
            e.step = step;
        }
        for c in &mut turn.checks {
            step += 1;
            c.step = step;
        }
    }
    t
}

#[test]
#[ignore]
fn audit_order() {
    let path = std::env::var("HB_CONTRIB_IN").expect("HB_CONTRIB_IN names the input file");
    let input: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut rows = vec![];
    for case in input.as_array().unwrap() {
        let session = PathBuf::from(case["session"].as_str().unwrap());
        let repo = PathBuf::from(case["repo"].as_str().unwrap());
        let mut row = json!({"id": case["id"]});
        match load_session_and_repo(&session, Some(repo.clone()), repo) {
            Err(_) => row["error"] = json!("unreadable"),
            Ok((parsed, repo, cfg)) => {
                for (name, trace) in [("full", parsed.clone()), ("order_free", order_free(&parsed))] {
                    let report = ledger::build_report_with_options(&trace, &repo, steer::check_lock_violations(&repo), &cfg, None);
                    row[name] = report.to_json();
                }
            }
        }
        rows.push(row);
    }
    let out = std::env::var("HB_CONTRIB_OUT").expect("HB_CONTRIB_OUT names the output file");
    std::fs::write(out, serde_json::to_string(&json!({"rows": rows})).unwrap()).unwrap();
}
