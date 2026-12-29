#!/usr/bin/env bash
# Local self-play loop: local Showdown server + Foul Play (opponent) + our bot.
# Every finished battle is written to the battle log dir by our bot (BattleLogExport).
#
# Usage:
#   selfplay/collect.sh [battles=10] [fp_search_ms=1000] [bot_search_ms=2500] [bot_worlds=8] [lanes=1]
#
# Each lane is its own pair of accounts: MegaBot<N> vs FoulPlay<N>, one bot process and one
# Foul Play process. Showdown allows one battle per account, so lanes need separate accounts.
# Battles are split across lanes; keep lanes near your spare CPU cores because each MCTS search
# uses real CPU time.
#
# Watchdog: each lane has its own supervisor. Every WATCH_INTERVAL seconds (default 10) it
# checks that the bot process is alive and that Foul Play is still moving (its log changed).
# If the bot died, Foul Play died, or no choice was logged for STALL_SECS seconds (default 300),
# the supervisor stops both processes of that lane and restarts it with the battles it has left.
# Other lanes are not touched.
#
# The bot defaults match ladder settings: SEARCH_TIME_MS=2500 with DETERMINIZATIONS=8. The
# 2500 ms budget is split across the 8 worlds (~312 ms each), same as the live bot.
#
# The first run starts the Showdown server (127.0.0.1:8000, --no-security) and leaves it
# running. Foul Play challenges our bot once per battle; our bot auto-accepts challenges
# from PS_OPPONENT. After the last battle the script stops the bots; the server stays up.
#
# Optional env vars:
#   BATTLE_LOG_DIR    battle logs (default: repo logs/)
#   SELFPLAY_LOG_DIR  lane logs (default: selfplay/logs/)
#   STALL_SECS        no Foul Play choice for this many seconds = restart lane (default 300)
#   WATCH_INTERVAL    watchdog check period in seconds (default 10)
#   RESTART_DELAY     wait before a restarted lane tries again (default 30)
#   BOT_PREFIX / FP_PREFIX   account prefixes (default MegaBot / FoulPlay)
#   SELFPLAY_TAG      JVM tag on self-play bots (default mgselfplay=1)
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SP="$ROOT/selfplay"
BATTLES="${1:-10}"
FP_SEARCH_MS="${2:-1000}"
BOT_SEARCH_MS="${3:-2500}"
BOT_WORLDS="${4:-8}"
LANES="${5:-1}"
STALL_SECS="${STALL_SECS:-300}"
WATCH_INTERVAL="${WATCH_INTERVAL:-10}"
# After a restart, wait this long before the next attempt. Showdown keeps a killed or stalled
# account in its old battle room until the battle timer runs out; a challenge before that fails.
RESTART_DELAY="${RESTART_DELAY:-30}"
BOT_PREFIX="${BOT_PREFIX:-MegaBot}"
FP_PREFIX="${FP_PREFIX:-FoulPlay}"
SELFPLAY_TAG="${SELFPLAY_TAG:-mgselfplay=1}"

LOG_DIR="${SELFPLAY_LOG_DIR:-$SP/logs}"
mkdir -p "$LOG_DIR"
# Battle logs can go to another disk: BATTLE_LOG_DIR=/path/to/logs selfplay/collect.sh ...
BATTLE_LOG_DIR="${BATTLE_LOG_DIR:-$ROOT/logs}"
mkdir -p "$BATTLE_LOG_DIR" || { echo "Cannot create BATTLE_LOG_DIR: $BATTLE_LOG_DIR" >&2; exit 2; }

if ! [[ "$LANES" =~ ^[1-9][0-9]*$ ]]; then
  echo "lanes must be a positive number, got: $LANES" >&2
  exit 2
fi
if ! [[ "$BATTLES" =~ ^[0-9]+$ ]] || [ "$BATTLES" -lt 1 ]; then
  echo "battles must be a positive number, got: $BATTLES" >&2
  exit 2
fi
if ! [[ "$STALL_SECS" =~ ^[0-9]+$ ]] || [ "$STALL_SECS" -lt 30 ]; then
  echo "STALL_SECS must be at least 30, got: $STALL_SECS" >&2
  exit 2
fi
if [ "$LANES" -gt "$BATTLES" ]; then
  LANES="$BATTLES"
fi

ADDR="ws://localhost:8000/showdown/websocket"

now() { date +%s; }
file_mtime() {
  stat -f %m "$1" 2>/dev/null || stat -c %Y "$1" 2>/dev/null || echo 0
}
# Completed battles in the current Foul Play attempt (last "W: x L: y" line of its log).
fp_done() {
  local last w l
  last="$(grep -a "W: " "$1" 2>/dev/null | tail -1)"
  w="$(printf '%s\n' "$last" | sed -nE 's/.*W: ([0-9]+).*/\1/p')"
  l="$(printf '%s\n' "$last" | sed -nE 's/.*L: ([0-9]+).*/\1/p')"
  if [[ "$w" =~ ^[0-9]+$ ]] && [[ "$l" =~ ^[0-9]+$ ]]; then
    echo $((w + l))
  else
    echo 0
  fi
}

start_server() {
  if curl -s -o /dev/null "http://127.0.0.1:8000/"; then
    echo "Showdown server already running on 127.0.0.1:8000"
    return
  fi
  # A fresh local server reuses room ids `battle-gen9ou-1`, `-2`, ... . Rename old local logs
  # first so the new battles do not overwrite them (still in the log dir, still exported).
  stamp="$(date +%Y%m%d-%H%M%S)"
  for f in "$BATTLE_LOG_DIR"/battle-gen9ou-*.txt; do
    [ -e "$f" ] || continue
    base="$(basename "$f")"
    # Local room ids are short (1, 2, ...); real ladder ids are 10-digit timestamps.
    if [[ "$base" =~ ^battle-gen9ou-[0-9]{1,6}(\.choices)?\.txt$ ]]; then
      if [[ "$base" == *.choices.txt ]]; then ext=".choices.txt"; else ext=".txt"; fi
      num="${base#battle-gen9ou-}"
      num="${num%$ext}"
      mv "$f" "$BATTLE_LOG_DIR/battle-local-${stamp}-${num}${ext}" 2>/dev/null || true
    fi
  done
  echo "Starting Showdown server..."
  (cd "$SP/pokemon-showdown" && node pokemon-showdown start 8000 > "$LOG_DIR/showdown.log" 2>&1 &)
  for _ in $(seq 1 40); do
    sleep 0.5
    curl -s -o /dev/null "http://127.0.0.1:8000/" && break
  done
  if ! curl -s -o /dev/null "http://127.0.0.1:8000/"; then
    echo "Showdown server did not start; see $LOG_DIR/showdown.log" >&2
    exit 1
  fi
  echo "Showdown server is up."
}

# Both bots pick a random team per battle from the same folder when it has files.
TEAM_DIR="${TRAINING_TEAMS_DIR:-$ROOT/Kotlin/src/main/resources/trainingteams}"
if [ -d "$TEAM_DIR" ] && [ -n "$(find "$TEAM_DIR" -maxdepth 1 -type f ! -name '.*' | head -1)" ]; then
  FP_TEAM="$TEAM_DIR"
else
  FP_TEAM="gen9/ou/selfplay"
fi
echo "Team folder: $TEAM_DIR (Foul Play team: $FP_TEAM)"

log_name() {
  # Lane 1 keeps the plain names when there is only one lane; more lanes get a suffix.
  local stem="$1" lane="$2"
  if [ "$LANES" -eq 1 ]; then echo "$LOG_DIR/$stem.log"; else echo "$LOG_DIR/$stem-$lane.log"; fi
}

# One lane with its own watchdog. Restarts only this lane's two processes.
run_lane() {
  local lane="$1" remaining="$2"
  local bot_user fp_user
  local fp_log bot_log fp_pid bot_pid attempt=0 reason m last_change last_mtime done_now
  fp_log="$(log_name foul-play "$lane")"
  bot_log="$(log_name bot "$lane")"

  while [ "$remaining" -gt 0 ]; do
    attempt=$((attempt + 1))
    # A killed or stalled account stays in its old battle room on the server, and Showdown
    # rejects a new challenge from it. So each retry uses fresh account names.
    if [ "$attempt" -eq 1 ]; then
      bot_user="${BOT_PREFIX}${lane}"
      fp_user="${FP_PREFIX}${lane}"
      : > "$fp_log"
      : > "$bot_log"
    else
      bot_user="${BOT_PREFIX}${lane}r${attempt}"
      fp_user="${FP_PREFIX}${lane}r${attempt}"
      printf '\n=== lane %s restart #%s as %s vs %s, %s battle(s) left ===\n' "$lane" "$((attempt - 1))" "$bot_user" "$fp_user" "$remaining" >> "$fp_log"
      printf '\n=== lane %s restart #%s as %s vs %s, %s battle(s) left ===\n' "$lane" "$((attempt - 1))" "$bot_user" "$fp_user" "$remaining" >> "$bot_log"
    fi
    echo "Lane $lane: $bot_user vs $fp_user, $remaining battle(s) left (attempt $attempt)"

    # Start the bot first. With mgselfplay set it does not challenge: it waits for Foul Play
    # and accepts its challenge (LobbyHandler). One challenge direction only, so the two
    # sides cannot deadlock by challenging each other at the same time.
    (cd "$ROOT/Kotlin" && exec env \
      JAVA_OPTS="-D$SELFPLAY_TAG" \
      PS_USERNAME="$bot_user" \
      PS_PASSWORD="" \
      PS_AVATAR="lucas" \
      PS_ADDRESS="$ADDR" \
      PS_OPPONENT="$fp_user" \
      BATTLE_FORMAT="gen9ou" \
      SEARCH_TIME_MS="$BOT_SEARCH_MS" \
      DETERMINIZATIONS="$BOT_WORLDS" \
      BATTLE_LOG_DIR="$BATTLE_LOG_DIR" \
      ./build/install/Kotlin/bin/Kotlin >> "$bot_log" 2>&1) &
    bot_pid=$!

    # Wait for the bot to log in before Foul Play challenges it. A challenge sent before the
    # account exists fails with "user was not found".
    for _ in $(seq 1 40); do
      grep -aq "Successfully logged in" "$bot_log" 2>/dev/null && break
      kill -0 "$bot_pid" 2>/dev/null || break
      sleep 0.5
    done
    sleep 2

    (cd "$SP/foul-play" && exec env PYTHONUNBUFFERED=1 "$SP/.venv/bin/python" run.py \
      --websocket-uri "$ADDR" \
      --ps-username "$fp_user" \
      --bot-mode challenge_user \
      --user-to-challenge "$bot_user" \
      --pokemon-format gen9ou \
      --team-name "$FP_TEAM" \
      --search-time-ms "$FP_SEARCH_MS" \
      --log-level INFO \
      --run-count "$remaining" >> "$fp_log" 2>&1) &
    fp_pid=$!

    last_change="$(now)"
    last_mtime="$(file_mtime "$fp_log")"
    reason=""
    while kill -0 "$fp_pid" 2>/dev/null; do
      sleep "$WATCH_INTERVAL"
      kill -0 "$fp_pid" 2>/dev/null || break
      if ! kill -0 "$bot_pid" 2>/dev/null; then
        reason="bot process exited"
        break
      fi
      m="$(file_mtime "$fp_log")"
      if [ "$m" != "$last_mtime" ]; then
        last_mtime="$m"
        last_change="$(now)"
      fi
      if [ $(( $(now) - last_change )) -ge "$STALL_SECS" ]; then
        reason="no Foul Play choice for ${STALL_SECS}s"
        break
      fi
    done

    if [ -n "$reason" ]; then
      echo "Lane $lane: watchdog restart ($reason)"
      kill "$bot_pid" "$fp_pid" 2>/dev/null || true
      sleep 2
      kill -9 "$bot_pid" "$fp_pid" 2>/dev/null || true
      wait "$fp_pid" 2>/dev/null || true
      wait "$bot_pid" 2>/dev/null || true
    else
      # Foul Play exited on its own after its run-count battles.
      sleep 2
      kill "$bot_pid" 2>/dev/null || true
      sleep 1
      kill -9 "$bot_pid" 2>/dev/null || true
      wait "$bot_pid" 2>/dev/null || true
      wait "$fp_pid" 2>/dev/null || true
    fi

    done_now="$(fp_done "$fp_log")"
    remaining=$((remaining - done_now))
    if [ "$remaining" -lt 0 ]; then remaining=0; fi
    if [ "$remaining" -gt 0 ]; then
      sleep "$RESTART_DELAY"
    fi
  done
  echo "Lane $lane: finished ($attempt attempt(s))"
}

before=$(ls "$BATTLE_LOG_DIR" 2>/dev/null | grep -c '\.txt$' || true)
start_server

LANE_PIDS=()
for lane in $(seq 1 "$LANES"); do
  # Split BATTLES across lanes: the first (BATTLES % LANES) lanes get one extra.
  count=$((BATTLES / LANES))
  if [ "$lane" -le $((BATTLES % LANES)) ]; then count=$((count + 1)); fi
  run_lane "$lane" "$count" &
  LANE_PIDS+=("$!")
done

# Wait for every lane supervisor (each one handles its own restarts).
for pid in "${LANE_PIDS[@]}"; do
  wait "$pid" 2>/dev/null || true
done

after=$(ls "$BATTLE_LOG_DIR" 2>/dev/null | grep -c '\.txt$' || true)
echo "Done. Battles run: $BATTLES across $LANES lane(s). New logs in $BATTLE_LOG_DIR: $((after - before))"
echo "Total .txt logs: $after"
echo "Self-play logs: $LOG_DIR"
echo "Logs: $LOG_DIR/foul-play*.log  $LOG_DIR/bot*.log  $LOG_DIR/showdown.log"
