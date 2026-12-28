//! Tiny CLI for the contract gates.
//!
//! ```text
//! cargo run -p state-contract --bin battle_state -- derive <log-file> [p1|p2]
//! cargo run -p state-contract --bin battle_state -- check <json-file>
//! cargo run -p state-contract --bin battle_state -- poke <json-file>
//! cargo run -p state-contract --bin battle_state -- sample
//! cargo run -p state-contract --bin battle_state -- dump-requests <log-file>
//! ```

use state_contract::{protocol, sample, BattleStateV1};

/// Dispatches the four subcommands and maps each outcome to a process exit code, so the CLI can
/// be used from shell gates (`derive && check`) without parsing output.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("derive") => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: battle_state derive <log-file> [p1|p2]");
                std::process::exit(2);
            };
            let perspective = args.get(2).map(String::as_str).unwrap_or("p1");
            let log = std::fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("cannot read {path}: {e}");
                std::process::exit(2);
            });
            let state = protocol::parse_log(&log, perspective);
            println!("{}", state.to_canonical_json().expect("derived state is invalid"));
            0
        }
        Some("check") => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: battle_state check <json-file>");
                std::process::exit(2);
            };
            let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("cannot read {path}: {e}");
                std::process::exit(2);
            });
            match check(&text) {
                Ok(()) => {
                    println!("ok: {path} round-trips identically");
                    0
                }
                Err(e) => {
                    eprintln!("FAIL: {path}");
                    for line in e {
                        eprintln!("  - {line}");
                    }
                    1
                }
            }
        }
        Some("poke") => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: battle_state poke <json-file>");
                std::process::exit(2);
            };
            let text = std::fs::read_to_string(path).expect("readable json");
            let state = BattleStateV1::from_json(&text).expect("valid contract json");
            match state.to_poke_engine_state() {
                Ok(s) => {
                    println!("{s}");
                    0
                }
                Err(errs) => {
                    for line in errs {
                        eprintln!("  - {line}");
                    }
                    1
                }
            }
        }
        Some("sample") => {
            let state = sample::sample_complete_state();
            println!("{}", state.to_canonical_json().expect("sample is valid"));
            0
        }
        Some("dump-requests") => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: battle_state dump-requests <log-file>");
                std::process::exit(2);
            };
            let log = std::fs::read_to_string(path).unwrap_or_else(|e| {
                eprintln!("cannot read {path}: {e}");
                std::process::exit(2);
            });
            match dump_requests(&log) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        _ => {
            eprintln!("usage: battle_state <derive|check|poke|sample|dump-requests> ...");
            2
        }
    };

    std::process::exit(code);
}

/// Emits one JSON line for every `|request|` in `log` that asks for a decision.
///
/// This is the offline data recorder for the neural net: for each request it replays the
/// protocol log up to that line, overlays the request (same steps as the live `prepare_state`),
/// completes the state and prints the canonical contract plus the degraded notes. Wait requests
/// and empty requests are skipped because no choice is made for them.
///
/// A failed replay still prints a line, with `error` set and `contract` null, so the exporter can
/// report it instead of silently dropping the decision.
fn dump_requests(log: &str) -> Result<(), String> {
    use serde_json::json;
    use std::io::Write as _;

    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut prefix = String::with_capacity(log.len());
    for (index, line) in log.lines().enumerate() {
        prefix.push_str(line);
        prefix.push('\n');
        let Some(body) = line.strip_prefix("|request|") else {
            continue;
        };
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        let request: serde_json::Value = match serde_json::from_str(body) {
            Ok(value) => value,
            Err(e) => {
                writeln!(
                    out,
                    "{}",
                    json!({"line": index + 1, "request_error": e.to_string()})
                )
                .map_err(|e| e.to_string())?;
                continue;
            }
        };
        if request.get("wait").and_then(|w| w.as_bool()) == Some(true) {
            continue;
        }

        let rqid = request.get("rqid").and_then(|v| v.as_u64());
        let kind = if request.get("teamPreview").and_then(|v| v.as_bool()) == Some(true) {
            "team_preview"
        } else if request
            .get("forceSwitch")
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|f| f.as_bool() == Some(true)))
        {
            "force_switch"
        } else if request.get("active").is_some() {
            "move"
        } else {
            "unknown"
        };

        let perspective = state_contract::request::perspective_of(body);
        let mut state = protocol::parse_log(&prefix, &perspective);
        let mut degraded: Vec<String> = Vec::new();
        let mut contract = serde_json::Value::Null;
        let mut poke_state: Option<String> = None;
        let result: Result<(), String> = (|| {
            state_contract::request::apply_request(&mut state, body)
                .map_err(|errs| errs.join("; "))?;
            let (complete, notes) = state.complete().map_err(|errs| errs.join("; "))?;
            degraded = notes;
            let text = complete.to_canonical_json().map_err(|errs| errs.join("; "))?;
            let serialized = complete
                .to_poke_engine_state()
                .map_err(|errs| errs.join("; "))?;
            contract = serde_json::from_str(&text).map_err(|e| format!("contract json: {e}"))?;
            poke_state = Some(serialized);
            Ok(())
        })();

        let record = json!({
            "line": index + 1,
            "turn": state.meta.turn,
            "rqid": rqid,
            "kind": kind,
            "perspective": perspective,
            "request": request,
            "contract": contract,
            "poke_state": poke_state,
            "degraded": degraded,
            "error": result.err(),
        });
        writeln!(out, "{record}").map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}

/// Round-trip check used by the `check` subcommand: parse, re-serialize canonically, and require
/// the bytes to match the input (ignoring trailing newline).
///
/// Trailing whitespace is ignored because editors add a final newline; anything else differing
/// means the file was hand-edited or produced by an older serializer, both of which the gates
/// want to catch.
fn check(text: &str) -> Result<(), Vec<String>> {
    let state = BattleStateV1::from_json(text).map_err(|e| vec![e])?;
    let canonical = state.to_canonical_json()?;
    if canonical.trim_end() == text.trim_end() {
        Ok(())
    } else {
        Err(vec![format!(
            "canonical form differs from input (input {} bytes, canonical {} bytes)",
            text.trim_end().len(),
            canonical.trim_end().len()
        )])
    }
}
