//! Test-only harnesses for `bench/contributions.py`, the v1.0.0 contribution study. Each runs only as an ignored
//! test that names its input and output files in `HB_CONTRIB_IN` and `HB_CONTRIB_OUT`:
//!
//!     cargo test --release -- --ignored --exact vault::contrib::propagation
//!
//! The switches they use (`Ablate`, `forget_windows`) exist only under `cfg(test)`, so the shipped binary, its
//! environment, client configuration and service cannot reach them. Outputs hold offsets, labels, opaque
//! placeholder numbers, hashes, window counts and timings, never a value.
use super::{Spread, Vault, placeholder_label};
use crate::detect::Detector;
use crate::protocols::{Kind, redact_request};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

fn input() -> Value {
    let path = std::env::var("HB_CONTRIB_IN").expect("HB_CONTRIB_IN names the input file");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn output(v: &Value) {
    let path = std::env::var("HB_CONTRIB_OUT").expect("HB_CONTRIB_OUT names the output file");
    std::fs::write(path, serde_json::to_string(v).unwrap()).unwrap();
}

/// The pinned distilled model from the cache, or the Privacy Filter with HB_CONTRIB_DETECTOR=privacy-filter.
fn detector() -> Detector {
    let model = match std::env::var("HB_CONTRIB_DETECTOR").as_deref() {
        Ok("privacy-filter") => &crate::models::PRIVACY_FILTER,
        _ => &crate::models::DISTILLED,
    };
    assert!(model.cached(), "the cache does not hold the pinned model; this harness never downloads");
    model.open(&model.cache_dir()).unwrap()
}

fn digest(v: &impl Hash) -> String {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Known-value propagation on and off. Every sequence starts from a fresh map under each policy; detection, the
/// replace list, session ids, placeholder assignment and text order are the same under all three:
/// `twice` (the shipped default), `all` (the other shipped setting) and `off` (no known-value pass).
/// Each replacement is attributed to the replace list, to detection (a detector or rule span) or to propagation.
#[test]
#[ignore]
fn propagation() {
    let input = input();
    let started = Instant::now();
    let mut det = Some(detector());
    let mut rows = vec![];
    for seq in input["sequences"].as_array().unwrap() {
        for policy in ["twice", "all", "off"] {
            let mut vault = Vault::new(det.take().unwrap());
            vault.counter = 500;
            vault.spread = if policy == "all" { Spread::All } else { Spread::Twice };
            vault.ablate.no_spread = policy == "off";
            for v in seq["replace"].as_array().into_iter().flatten() {
                vault.lists.replace.insert(v.as_str().unwrap().to_string());
            }
            let mut numbers: HashMap<String, usize> = HashMap::new();
            for (i, t) in seq["texts"].as_array().unwrap().iter().enumerate() {
                let text = t["text"].as_str().unwrap();
                let session = t["session"].as_str().unwrap();
                // the same spans and list ranges that replacements_in reads; the span cache changes no evidence
                let spans = vault.spans(text).unwrap();
                let listed = vault.listed(text, &spans);
                let found = vault.replacements_in(text, Some(session), false).unwrap();
                let chars = |b: usize| text[..b].chars().count();
                let mut repl = vec![];
                for (s, e, ph) in &found {
                    let source = if listed.iter().any(|&(a, b)| a <= *s && *e <= b) {
                        "list"
                    } else if spans.iter().any(|sp| sp.start == *s && sp.end == *e) {
                        "detection"
                    } else {
                        "propagation"
                    };
                    let next = numbers.len();
                    let no = *numbers.entry(ph.clone()).or_insert(next);
                    repl.push(json!([chars(*s), chars(*e), source, placeholder_label(ph), no]));
                }
                rows.push(json!({"sequence": seq["id"], "policy": policy, "text": i, "repl": repl}));
            }
            let Vault { detector, .. } = vault;
            det = Some(detector);
        }
    }
    output(&json!({"rows": rows, "elapsed_ms": started.elapsed().as_millis() as u64}));
}

/// In-process request redaction with one reuse path removed at a time: `full`, `no_window_cache` (the detector's
/// window cache emptied before each timed call, outside the timer) and `no_history_reuse` (resent history is
/// redacted again instead of reusing the string sent before). Each condition has its own map and detector, primed
/// with the same requests; the order of conditions rotates per input. Each row has the elapsed time of
/// `protocols::redact_request`, the windows the detector classified and hashes of the redacted body and its
/// restore scope, so outputs can be matched before timings are paired.
#[test]
#[ignore]
fn reuse_paths() {
    let input = input();
    let upstream = input["upstream"].as_str().unwrap_or("stub");
    let conditions = ["full", "no_window_cache", "no_history_reuse"];
    let mut vaults: Vec<Vault> = conditions.iter().map(|_| Vault::new(detector())).collect();
    for vault in vaults.iter_mut() {
        vault.counter = 500; // the same placeholder numbers in every condition, so outputs can be compared
    }
    vaults[2].ablate.no_history_reuse = true;
    let mut rows = vec![];
    for w in input["workloads"].as_array().unwrap() {
        let name = w["name"].as_str().unwrap();
        for vault in vaults.iter_mut() {
            for body in w["prime"].as_array().into_iter().flatten() {
                redact_request(upstream, Kind::Anthropic, body.clone(), vault).unwrap();
            }
        }
        for (i, body) in w["requests"].as_array().unwrap().iter().enumerate() {
            for k in 0..conditions.len() {
                let c = (i + k) % conditions.len();
                let vault = &mut vaults[c];
                if conditions[c] == "no_window_cache" {
                    vault.detector.forget_windows();
                }
                let before = vault.detector.remembered_windows();
                let body = body.clone();
                let t = Instant::now();
                let (out, scope) = redact_request(upstream, Kind::Anthropic, body, vault).unwrap();
                let ns = t.elapsed().as_nanos() as u64;
                let after = vault.detector.remembered_windows();
                let classified = if conditions[c] == "no_window_cache" || after < before { after } else { after - before };
                let mut scope: Vec<String> = scope.into_iter().collect();
                scope.sort();
                rows.push(json!({"workload": name, "input": i, "condition": conditions[c], "position": k, "ns": ns,
                                 "windows": classified, "out": digest(&out.to_string()), "scope": digest(&scope),
                                 "scope_n": scope.len()}));
            }
        }
    }
    output(&json!({"rows": rows}));
}
