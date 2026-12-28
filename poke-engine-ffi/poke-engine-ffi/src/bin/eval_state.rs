//! Scores poke-engine state strings with the hand-written evaluation function.
//!
//! Reads one serialized poke-engine state per line from stdin; prints one score per line.
//! Higher is better for side one (our seat). This is the same `evaluate` the MCTS uses at
//! its leaf nodes, exposed so the offline check can compare the neural score against it.
//!
//! Usage: `printf '%s\n' "$STATE" | eval_state`

use poke_engine::engine::evaluate::evaluate;
use poke_engine::state::State;
use std::io::{self, BufRead, Write};

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                eprintln!("read error: {e}");
                std::process::exit(1);
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let state = State::deserialize(trimmed);
        let score = evaluate(&state);
        if let Err(e) = writeln!(out, "{score:.6}") {
            eprintln!("write error: {e}");
            std::process::exit(1);
        }
    }
    if let Err(e) = out.flush() {
        eprintln!("write error: {e}");
        std::process::exit(1);
    }
}
