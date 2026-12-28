#!/usr/bin/env bash
# Build the bot on Linux (for example in a Kaggle notebook).
#
# Steps:
#   1. install Rust with rustup if cargo is missing,
#   2. build the Rust engine library (libpoke_engine_ffi.so),
#   3. build the Kotlin bot, including the UniFFI bindings, with Gradle.
#
# Requirements: bash, curl, a JDK 24 (Kotlin toolchain), network access for crates and Gradle.
# Optional env vars:
#   CARGO_BIN   path to cargo (default: $HOME/.cargo/bin/cargo, else cargo on PATH)
#   POKE_ENGINE_LIB  full path to the library at runtime (default: repo target/release/<os name>)
#   MG_REPO_ROOT     repository root at runtime (default: found from the working directory)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

if [ -n "${CARGO_BIN:-}" ]; then
    : # use the value the caller gave
elif [ -x "$HOME/.cargo/bin/cargo" ]; then
    CARGO_BIN="$HOME/.cargo/bin/cargo"
elif command -v cargo >/dev/null 2>&1; then
    CARGO_BIN="$(command -v cargo)"
else
    echo "cargo not found; installing Rust with rustup..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path
    CARGO_BIN="$HOME/.cargo/bin/cargo"
fi
export CARGO_BIN
export PATH="$(dirname "$CARGO_BIN"):$PATH"
echo "Using cargo: $CARGO_BIN"
"$CARGO_BIN" --version

echo "Building Rust engine library (release)..."
(cd poke-engine-ffi && "$CARGO_BIN" build --release)

echo "Building Kotlin bot (includes UniFFI bindings)..."
(cd Kotlin && ./gradlew --no-daemon installDist)

echo
echo "Build finished."
echo "Native library: poke-engine-ffi/target/release/libpoke_engine_ffi.so"
echo "Start the bot with: cd Kotlin && ./build/install/Kotlin/bin/Kotlin"
