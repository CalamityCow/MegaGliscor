//! Kotlin-facing bridge over `poke-engine` and the state contract.
//!
//! Two layers live here:
//!
//! 1. raw engine access ([`best_move_mcts`], [`legal_options`], [`debug_roundtrip_state`]) for
//!    debugging and experiments;
//! 2. the production pipeline ([`prepare_state`]), which turns a protocol log plus a request
//!    into a simulator-ready string and reports every assumption it made.
//!
//! Everything here runs synchronously on the caller's thread; there is no background search or
//! state cache, so each call re-deserializes the state.

use poke_engine::mcts::perform_mcts;
use poke_engine::state::State;
use state_contract::{protocol, request, BattleStateV1, PokemonSlot};
use std::time::Duration;

// Required once per crate when using proc-macro-only (no .udl file) mode.
uniffi::setup_scaffolding!();

/// One root option's search statistics, as returned to Kotlin.
///
/// `average_score` is the mean evaluation of lines through this option and `visits` is how many
/// iterations explored it. The Kotlin client currently ranks by `average_score`; visit count is
/// the more standard DUCT statistic and is exposed so that policy can change without an FFI
/// change.
#[derive(uniffi::Record)]
pub struct MoveResult {
    /// Engine choice string: a bare move id (`earthquake`, `stealthrock-tera`) or species id.
    pub move_choice: String,
    /// Mean evaluation of this option's subtree, from side one's point of view.
    pub average_score: f32,
    /// Number of MCTS iterations that visited this root option.
    pub visits: i64,
}

/// The full root breakdown of one MCTS run.
///
/// Both sides are returned because the engine searches them jointly (DUCT): side two's numbers
/// are a model of the opponent's likely replies, not a recommendation for them.
#[derive(uniffi::Record)]
pub struct SearchResult {
    /// Our options, one entry per legal move/switch.
    pub side_one: Vec<MoveResult>,
    /// The opponent's options under the same search, for analysis only.
    pub side_two: Vec<MoveResult>,
    /// Total iterations performed (useful when searching by time, to see the budget used).
    pub iterations: i64,
}

/// Runs poke-engine's decoupled-UCT MCTS from a serialized state string and
/// returns per-move average score + visit counts for BOTH sides (side_two's
/// numbers are informative but you'll generally only act on side_one's,
/// unless you're using this to also model what the opponent is likely to do).
///
/// Cost: one call allocates a full `State` from the string and runs the search on the calling
/// thread, so Kotlin must not issue concurrent calls for the same engine state.
///
/// - `time_ms`: soft time budget for the search.
/// - `iterations`: if nonzero, search this many iterations instead of by
///   time (time_ms is ignored in that case). Pass 0 to search by time.
#[uniffi::export]
pub fn best_move_mcts(state_str: String, time_ms: u64, iterations: u32) -> SearchResult {
    let mut state = State::deserialize(&state_str);
    let (s1_options, s2_options) = state.root_get_all_options();

    let result = perform_mcts(
        &mut state,
        s1_options,
        s2_options,
        Duration::from_millis(time_ms),
        iterations,
    );

    let side_one = result
        .s1
        .iter()
        .map(|r| MoveResult {
            move_choice: r.move_choice.to_string(&state.side_one),
            average_score: r.average_score(),
            visits: r.visits as i64,
        })
        .collect();

    let side_two = result
        .s2
        .iter()
        .map(|r| MoveResult {
            move_choice: r.move_choice.to_string(&state.side_two),
            average_score: r.average_score(),
            visits: r.visits as i64,
        })
        .collect();

    SearchResult {
        side_one,
        side_two,
        iterations: result.iteration_count as i64,
    }
}

/// Parses `state_str` and immediately re-serializes it. Use this from Kotlin
/// while you're building your state-string converter: if your hand-built
/// string doesn't round-trip cleanly (or poke-engine panics on it), you know
/// your serialization is wrong before you ever get to debugging a search
/// result that just looks "off".
#[uniffi::export]
pub fn debug_roundtrip_state(state_str: String) -> String {
    State::deserialize(&state_str).serialize()
}

/// Lists the legal moves/switches for both sides as poke-engine sees them,
/// using the same move-name strings best_move_mcts returns. Handy for
/// sanity-checking that your state string produced the move set you expected.
#[uniffi::export]
pub fn legal_options(state_str: String) -> Vec<Vec<String>> {
    let state = State::deserialize(&state_str);
    let (s1_options, s2_options) = state.root_get_all_options();
    vec![
        s1_options
            .iter()
            .map(|m| m.to_string(&state.side_one))
            .collect(),
        s2_options
            .iter()
            .map(|m| m.to_string(&state.side_two))
            .collect(),
    ]
}


/// Trivial export used by the Kotlin `Tests.connectionTest` smoke check to prove the dylib loads
/// and the UniFFI bridge is wired, before any state is involved.
#[uniffi::export]
pub fn test_connection() -> String {
    "Hello from Rust MegaGliscor engine!".to_string()
}

// ---------------------------------------------------------------------------
// State contract pipeline
// ---------------------------------------------------------------------------

/// The contract version this build speaks, so the client can refuse a mismatch instead of
/// silently sending a document the Rust side cannot parse.
#[uniffi::export]
pub fn contract_version() -> u32 {
    state_contract::CONTRACT_VERSION
}

#[derive(uniffi::Record)]
pub struct PreparedState {
    /// State string ready for `best_move_mcts`. Empty when `error` is set.
    pub poke_state: String,
    /// The canonical contract document this was built from, for logs and replays.
    pub contract_json: String,
    /// Every value the pipeline had to assume, one line per assumption.
    pub degraded: Vec<String>,
    pub error: Option<String>,
}

/// Builds a simulator-ready state from everything the client knows.
///
/// - `log`: the raw Showdown protocol lines for this battle so far (public information).
/// - `request_json`: the `|request|` payload (authoritative private information for our side).
///
/// The pipeline is: buffer the protocol into a contract state, overlay the request on our
/// side, fill species-known slots from the vendored species table, then serialize. Nothing is
/// guessed silently: every assumption is returned in `degraded`, and anything the tracker
/// could not identify comes back as an `error` with the offending slots named.
#[uniffi::export]
pub fn prepare_state(log: String, request_json: String) -> PreparedState {
    let state = match track(&log, &request_json) {
        Ok(state) => state,
        Err(message) => return failed(message),
    };

    let (complete, degraded) = match state.complete() {
        Ok(pair) => pair,
        Err(errors) => return failed(errors.join("; ")),
    };

    prepared_from(&complete, degraded)
}

/// Replays `log` and overlays `request_json`, the two steps every pipeline entry point shares.
fn track(log: &str, request_json: &str) -> Result<BattleStateV1, String> {
    let perspective = request::perspective_of(request_json);
    let mut state = protocol::parse_log(log, &perspective);
    request::apply_request(&mut state, request_json).map_err(|errors| errors.join("; "))?;
    Ok(state)
}

/// Serializes one already-resolved state, keeping the canonical JSON even when the simulator
/// string is rejected so a dump still shows what the pipeline built.
fn prepared_from(state: &BattleStateV1, degraded: Vec<String>) -> PreparedState {
    let contract_json = match state.to_canonical_json() {
        Ok(json) => json,
        Err(errors) => {
            return PreparedState {
                poke_state: String::new(),
                contract_json: String::new(),
                degraded,
                error: Some(errors.join("; ")),
            };
        }
    };
    match state.to_poke_engine_state() {
        Ok(poke_state) => PreparedState {
            poke_state,
            contract_json,
            degraded,
            error: None,
        },
        Err(errors) => PreparedState {
            poke_state: String::new(),
            contract_json,
            degraded,
            error: Some(errors.join("; ")),
        },
    }
}

/// Error result shared by the pipeline entry points.
fn failed(message: String) -> PreparedState {
    PreparedState {
        poke_state: String::new(),
        contract_json: String::new(),
        degraded: Vec::new(),
        error: Some(message),
    }
}

/// Builds `count` determinized states from the same tracked battle.
///
/// World 0 is always the most-likely usage set for every unknown slot (the same state
/// [`prepare_state`] produces); worlds 1.. are sampled from the usage frequency tables, with
/// `seed` making the draw reproducible. The client runs the search on each world and averages
/// the root choice.
///
/// Falls back to exactly one state (the single-set path) when `count <= 1` or the battle has
/// no unknown slots. A tracking or sampling failure comes back as a single entry with `error`
/// set, so the caller can fall back to [`prepare_state`].
#[uniffi::export]
pub fn prepare_determinizations(
    log: String,
    request_json: String,
    count: u32,
    seed: u64,
) -> Vec<PreparedState> {
    let state = match track(&log, &request_json) {
        Ok(state) => state,
        Err(message) => return vec![failed(message)],
    };

    let has_unknown = [&state.sides.one, &state.sides.two]
        .iter()
        .any(|side| side.team.iter().any(|slot| matches!(slot, PokemonSlot::Unknown(_))));

    if count <= 1 || !has_unknown {
        let (complete, degraded) = match state.complete() {
            Ok(pair) => pair,
            Err(errors) => return vec![failed(errors.join("; "))],
        };
        return vec![prepared_from(&complete, degraded)];
    }

    let hypotheses = match state.sample_hypotheses(count as usize, seed) {
        Ok(hypotheses) => hypotheses,
        Err(errors) => return vec![failed(errors.join("; "))],
    };

    let mut out = Vec::with_capacity(hypotheses.len());
    for hypothesis in &hypotheses {
        let determinized = match state.determinize(hypothesis) {
            Ok(state) => state,
            Err(errors) => return vec![failed(errors.join("; "))],
        };
        let label = hypothesis.label.clone().unwrap_or_else(|| "hypothesis".to_string());
        let degraded = vec![format!(
            "determinization '{label}' (weight {:.3}): unknown slots filled from the usage table ({})",
            hypothesis.weight,
            state_contract::usage::source()
        )];
        out.push(prepared_from(&determinized, degraded));
    }
    out
}