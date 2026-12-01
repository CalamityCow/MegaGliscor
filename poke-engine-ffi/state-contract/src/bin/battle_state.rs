//! Tiny CLI for the contract gates.
//!
//! ```text
//! cargo run -p state-contract --bin battle_state -- derive <log-file> [p1|p2]
//! cargo run -p state-contract --bin battle_state -- check <json-file>
//! cargo run -p state-contract --bin battle_state -- poke <json-file>
//! cargo run -p state-contract --bin battle_state -- sample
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
        _ => {
            eprintln!("usage: battle_state <derive|check|poke|sample> ...");
            2
        }
    };

    std::process::exit(code);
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
