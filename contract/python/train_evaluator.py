"""Trains the small evaluator net and checks its score against the hand-written evaluation.

Step 4 + 5 of the neural-net plan:

1. Load `data/decisions.jsonl`, keep the decision points that sit in a battle (move and
   force-switch requests; team preview is skipped).
2. Encode each state with `feature_encoder.encode_row`, and also encode a mirrored copy
   (sides swapped, label 1 - outcome). This doubles the data and balances wins and losses
   to 50/50, so no class weights are needed.
3. Train with label smoothing (0.1), dropout (0.4) and early stopping on a held-out slice
   of training battles. Without early stopping the net memorizes the training battles
   within one epoch and its probabilities become badly overconfident.
4. Get the hand-written score for each state from the Rust `eval_state` tool (poke-engine's
   `evaluate`), and a simple HP-difference baseline. Mirrored rows reuse the negated score
   (the hand-written score is taken as antisymmetric; HP difference negates exactly).
5. Train the evaluator net with 5-fold cross-validation grouped by battle, so rows from one
   battle never appear in both training and test. Report AUC, log-loss and accuracy for the
   neural score, the hand-written score, HP difference, and a constant 0.5.
6. Pick the neural variant with the lower mean CV log-loss. Train it on all rows and save it
   to `models/evaluator.pt`, but only when it beats the existing checkpoint's CV score under
   the same protocol (or, for an older checkpoint without a CV protocol, when it beats
   always-0.5); otherwise keep the existing file.

Run:
    .venv/bin/python contract/python/train_evaluator.py
"""

from __future__ import annotations

import argparse
import copy
import json
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import numpy as np
import torch
import torch.nn as nn

import feature_encoder as fe
from neural_eval import DEFAULT_CONFIG, EvaluatorNet, load_evaluator

ROOT = Path(__file__).resolve().parents[2]
DEFAULT_DATA = ROOT / "data" / "decisions.jsonl"
DEFAULT_MODEL = ROOT / "models" / "evaluator.pt"
ENGINE_BIN_CANDIDATES = (
    ROOT / "poke-engine-ffi" / "target" / "debug" / "eval_state",
    ROOT / "poke-engine-ffi" / "target" / "release" / "eval_state",
)

FOLDS = 5
SEED = 0
CV_PROTOCOL = "mirrored-v1"


def find_engine_bin(explicit: Optional[str]) -> Path:
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise SystemExit("eval_state binary not found: %s" % explicit)
        return path
    for path in ENGINE_BIN_CANDIDATES:
        if path.is_file():
            return path
    raise SystemExit(
        "eval_state binary not found; build it with: "
        "cd poke-engine-ffi && cargo build -p poke-engine-ffi --bin eval_state"
    )


def engine_scores(poke_states: Sequence[str], binary: Path) -> np.ndarray:
    """Runs the hand-written evaluation over many poke-engine state strings in one call."""
    proc = subprocess.run(
        [str(binary)],
        input="\n".join(poke_states) + "\n",
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError("eval_state failed: %s" % proc.stderr.strip())
    scores = [float(token) for token in proc.stdout.split()]
    if len(scores) != len(poke_states):
        raise RuntimeError(
            "eval_state returned %d scores for %d states" % (len(scores), len(poke_states))
        )
    return np.array(scores, dtype=np.float32)


def _hp_fraction(slot: Dict[str, Any]) -> float:
    if slot.get("kind") == "known":
        max_hp = float(slot.get("max_hp") or 0)
        return float(slot.get("hp") or 0) / max_hp if max_hp > 0 else 0.0
    pct = (slot.get("revealed") or {}).get("hp_percent")
    return 0.0 if pct is None else float(pct) / 100.0


def hp_difference(state: Dict[str, Any]) -> float:
    """Trivial baseline: our remaining team HP fraction minus the opponent's."""
    sides = state.get("sides") or {}
    ours = sum(_hp_fraction(s) for s in (sides.get("one") or {}).get("team") or [])
    theirs = sum(_hp_fraction(s) for s in (sides.get("two") or {}).get("team") or [])
    return ours - theirs


def mirror_state(state: Dict[str, Any]) -> Dict[str, Any]:
    """Returns a copy of the state with `sides.one` and `sides.two` swapped."""
    mirrored = copy.deepcopy(state)
    sides = mirrored.get("sides")
    if isinstance(sides, dict):
        sides["one"], sides["two"] = sides.get("two"), sides.get("one")
    return mirrored


def load_dataset(
    data_path: Path, binary: Path
) -> Tuple[
    np.ndarray,
    np.ndarray,
    np.ndarray,
    np.ndarray,
    np.ndarray,
    np.ndarray,
    Tuple[np.ndarray, np.ndarray],
    Dict[str, Any],
]:
    rows: List[Dict[str, Any]] = []
    with data_path.open(encoding="utf-8") as handle:
        for line in handle:
            row = json.loads(line)
            if not isinstance(row.get("state"), dict) or row.get("outcome") is None:
                continue
            if row.get("kind") == "team_preview":
                continue
            if not row.get("poke_state"):
                continue
            rows.append(row)
    if not rows:
        raise SystemExit("no usable rows in %s" % data_path)

    scores = engine_scores([row["poke_state"] for row in rows], binary)
    vectors = [fe.encode_row(row) for row in rows]
    numeric = np.array([v[: fe.NUMERIC_DIM] for v in vectors], dtype=np.float32)
    ids = np.array([[int(x) for x in v[fe.NUMERIC_DIM :]] for v in vectors], dtype=np.int64)
    y = np.array([float(row["outcome"]) for row in rows], dtype=np.float32)
    hp = np.array([hp_difference(row["state"]) for row in rows], dtype=np.float32)
    battles = np.array([str(row["battle"]) for row in rows])

    # Mirror every row: swap the two sides and flip the label (win -> loss, loss -> win).
    # This doubles the data and balances wins and losses 50/50, so the net learns
    # "which side is ahead" instead of "our side usually loses".
    mirror_vectors = [
        fe.encode_row({"state": mirror_state(row["state"])}) for row in rows
    ]
    numeric_m = np.array([v[: fe.NUMERIC_DIM] for v in mirror_vectors], dtype=np.float32)
    ids_m = np.array([[int(x) for x in v[fe.NUMERIC_DIM :]] for v in mirror_vectors], dtype=np.int64)

    info = {
        "rows": len(rows),
        "battles": len(set(battles.tolist())),
        "wins": int(np.sum(y > 0.5)),
        "losses": int(np.sum(y <= 0.5)),
    }
    return numeric, ids, y, scores, hp, battles, (numeric_m, ids_m), info


def make_folds(battles: np.ndarray, y: np.ndarray, folds: int = FOLDS) -> List[List[str]]:
    """Splits battle ids into `folds` groups, alternating wins and losses for balance."""
    outcome: Dict[str, float] = {}
    for battle, label in zip(battles.tolist(), y.tolist()):
        outcome[battle] = max(outcome.get(battle, 0.0), float(label))
    wins = sorted(b for b, o in outcome.items() if o > 0.5)
    losses = sorted(b for b, o in outcome.items() if o <= 0.5)
    ordered: List[str] = []
    for index in range(max(len(wins), len(losses))):
        if index < len(wins):
            ordered.append(wins[index])
        if index < len(losses):
            ordered.append(losses[index])
    return [ordered[i::folds] for i in range(folds)]


def fit_model(
    numeric: np.ndarray,
    ids: np.ndarray,
    y: np.ndarray,
    battles: np.ndarray,
    use_ids: bool,
    seed: int,
    dropout: float = 0.4,
    lr: float = 5e-4,
    weight_decay: float = 1e-2,
    batch_size: int = 64,
    max_steps: int = 2400,
    eval_every: int = 100,
    patience_steps: int = 300,
    label_smoothing: float = 0.1,
    val_fraction: float = 0.1,
) -> Tuple[EvaluatorNet, np.ndarray, np.ndarray]:
    """Trains one net on (numeric, ids, y, battles) and returns (model, mean, std).

    A slice of whole battles is held out for early stopping: every `eval_every` steps the
    validation log-loss is checked and the best weights are kept; training stops after
    `patience_steps` with no better validation score. Labels are smoothed toward 0.5 to
    stop the net from becoming overconfident.
    """
    torch.manual_seed(seed)
    np.random.seed(seed)
    rng = np.random.RandomState(seed)

    unique_battles = np.array(sorted(set(battles.tolist())))
    val_battles = unique_battles[rng.rand(len(unique_battles)) < val_fraction]
    val_mask = np.isin(battles, val_battles)
    train_mask = ~val_mask
    has_val = bool(val_mask.any() and train_mask.any())
    if not has_val:
        train_mask = np.ones(len(y), dtype=bool)
        val_mask = np.zeros(len(y), dtype=bool)
        max_steps = min(max_steps, 400)

    mean = numeric[train_mask].mean(axis=0).astype(np.float32)
    std = numeric[train_mask].std(axis=0).astype(np.float32)
    std = np.where(std < 1e-3, 1.0, std).astype(np.float32)
    x = torch.tensor((numeric - mean) / std, dtype=torch.float32)
    id_t = torch.tensor(ids, dtype=torch.long)
    y_t = torch.tensor(y, dtype=torch.float32)
    train_index = torch.tensor(np.flatnonzero(train_mask), dtype=torch.long)
    val_index = torch.tensor(np.flatnonzero(val_mask), dtype=torch.long)

    config = dict(DEFAULT_CONFIG)
    config["use_ids"] = use_ids
    config["dropout"] = dropout
    model = EvaluatorNet(
        numeric_dim=config["numeric_dim"],
        categorical_dim=config["categorical_dim"],
        hash_buckets=config["hash_buckets"],
        embed_dim=config["embed_dim"],
        hidden=config["hidden"],
        dropout=dropout,
        use_ids=use_ids,
    )
    optimizer = torch.optim.AdamW(model.parameters(), lr=lr, weight_decay=weight_decay)
    loss_fn = nn.BCEWithLogitsLoss()
    best_val = float("inf")
    best_step = 0
    best_state: Optional[Dict[str, torch.Tensor]] = None
    step = 0
    model.train()
    while step < max_steps:
        order = train_index[torch.randperm(len(train_index))]
        for start in range(0, len(order), batch_size):
            batch = order[start : start + batch_size]
            if len(batch) == 0:
                continue
            optimizer.zero_grad()
            logits = model(x[batch], id_t[batch] if use_ids else None)
            targets = y_t[batch] * (1.0 - label_smoothing) + 0.5 * label_smoothing
            loss = loss_fn(logits, targets)
            loss.backward()
            optimizer.step()
            step += 1
            if step % eval_every == 0:
                if has_val:
                    model.eval()
                    with torch.no_grad():
                        val_logits = model(x[val_index], id_t[val_index] if use_ids else None)
                    val_p = torch.sigmoid(val_logits).numpy()
                    val_ll = log_loss(y[val_mask], val_p)
                    if val_ll < best_val:
                        best_val = val_ll
                        best_step = step
                        best_state = {
                            key: value.detach().clone() for key, value in model.state_dict().items()
                        }
                    model.train()
                else:
                    best_step = step
                if step - best_step >= patience_steps:
                    break
            if step >= max_steps:
                break
        if step - best_step >= patience_steps:
            break
    if best_state is not None:
        model.load_state_dict(best_state)
    model.eval()
    print(
        "  %s fit (seed %d): stopped at step %d, best step %d (val logloss %.3f)"
        % ("neural+ids" if use_ids else "neural-numeric", seed, step, best_step, best_val)
    )
    return model, mean, std


def predict_probs(
    model: EvaluatorNet,
    mean: np.ndarray,
    std: np.ndarray,
    numeric: np.ndarray,
    ids: np.ndarray,
) -> np.ndarray:
    x = torch.tensor((numeric - mean) / std, dtype=torch.float32)
    with torch.no_grad():
        logits = model(x, torch.tensor(ids, dtype=torch.long) if model.use_ids else None)
    return torch.sigmoid(logits).numpy()


def auc(y_true: np.ndarray, scores: np.ndarray) -> float:
    """Probability that a random win state scores above a random loss state (ties count 0.5)."""
    positive = scores[y_true > 0.5]
    negative = scores[y_true <= 0.5]
    if len(positive) == 0 or len(negative) == 0:
        return float("nan")
    diff = positive[:, None] - negative[None, :]
    return float(((diff > 0).sum() + 0.5 * (diff == 0).sum()) / (len(positive) * len(negative)))


def log_loss(y_true: np.ndarray, probs: np.ndarray) -> float:
    p = np.clip(probs.astype(np.float64), 1e-6, 1.0 - 1e-6)
    return float(-np.mean(y_true * np.log(p) + (1.0 - y_true) * np.log(1.0 - p)))


def accuracy(y_true: np.ndarray, probs: np.ndarray) -> float:
    return float(np.mean((probs > 0.5) == (y_true > 0.5)))


def calibrate_1d(train_scores: np.ndarray, train_y: np.ndarray):
    """Fits a 1-D logistic map (2 parameters) from a raw score to a win probability."""
    mu = float(train_scores.mean())
    sd = float(train_scores.std()) or 1.0
    z = (train_scores.astype(np.float64) - mu) / sd
    target = train_y.astype(np.float64)
    a, b = 0.0, 0.0
    for _ in range(800):
        logits = np.clip(a * z + b, -30.0, 30.0)
        p = 1.0 / (1.0 + np.exp(-logits))
        a -= 0.2 * float(np.mean((p - target) * z))
        b -= 0.2 * float(np.mean(p - target))

    def predict(scores: np.ndarray) -> np.ndarray:
        logits = np.clip(a * ((scores.astype(np.float64) - mu) / sd) + b, -30.0, 30.0)
        return 1.0 / (1.0 + np.exp(-logits))

    return predict


def main() -> int:
    parser = argparse.ArgumentParser(description="Train and check the neural state evaluator.")
    parser.add_argument("--data", default=str(DEFAULT_DATA))
    parser.add_argument("--out", default=str(DEFAULT_MODEL))
    parser.add_argument("--bin", default=None, help="path to the eval_state binary")
    args = parser.parse_args()

    numeric, ids, y, engine, hp, battles, (numeric_m, ids_m), info = load_dataset(
        Path(args.data), find_engine_bin(args.bin)
    )
    print(
        "dataset: %(rows)d decision rows from %(battles)d battles (%(wins)d win rows, %(losses)d loss rows)" % info
    )
    # Training and test sets use original rows plus their mirrors (label 1 - outcome).
    # A mirrored row keeps its battle id, so a battle never splits across train/test.
    # Mirrored baseline scores: HP difference negates exactly; the hand-written score is
    # taken as antisymmetric (score of side one -> minus score when sides swap).
    numeric_aug = np.concatenate([numeric, numeric_m])
    ids_aug = np.concatenate([ids, ids_m])
    y_aug = np.concatenate([y, 1.0 - y])
    battles_aug = np.concatenate([battles, battles])
    engine_aug = np.concatenate([engine, -engine])
    hp_aug = np.concatenate([hp, -hp])
    print(
        "mirrored dataset: %d rows (%d win rows, %d loss rows)"
        % (len(y_aug), int(np.sum(y_aug > 0.5)), int(np.sum(y_aug <= 0.5)))
    )

    folds = make_folds(battles, y)
    per_method: Dict[str, List[Tuple[float, float, float]]] = {}
    print()
    print("5-fold cross-validation by battle (rows from one battle never split across train/test)")
    print("%-18s %-24s %6s %8s %8s %6s" % ("method", "fold/test battles", "rows", "auc", "logloss", "acc"))
    for fold_index, test_battles in enumerate(folds):
        test_mask = np.isin(battles_aug, test_battles)
        train_mask = ~test_mask
        if not test_mask.any() or not train_mask.any():
            continue
        y_test = y_aug[test_mask]
        y_train = y_aug[train_mask]

        results: Dict[str, Tuple[float, float, float]] = {}
        for name, use_ids in (("neural+ids", True), ("neural-numeric", False)):
            model, mean, std = fit_model(
                numeric_aug[train_mask],
                ids_aug[train_mask],
                y_train,
                battles_aug[train_mask],
                use_ids=use_ids,
                seed=SEED + fold_index,
            )
            probs = predict_probs(model, mean, std, numeric_aug[test_mask], ids_aug[test_mask])
            results[name] = (auc(y_test, probs), log_loss(y_test, probs), accuracy(y_test, probs))

        engine_prob = calibrate_1d(engine_aug[train_mask], y_train)(engine_aug[test_mask])
        results["hand-written"] = (
            auc(y_test, engine_aug[test_mask]),
            log_loss(y_test, engine_prob),
            accuracy(y_test, engine_prob),
        )

        hp_prob = calibrate_1d(hp_aug[train_mask], y_train)(hp_aug[test_mask])
        results["hp-difference"] = (
            auc(y_test, hp_aug[test_mask]),
            log_loss(y_test, hp_prob),
            accuracy(y_test, hp_prob),
        )

        constant = np.full(len(y_test), 0.5)
        results["constant-0.5"] = (auc(y_test, constant), log_loss(y_test, constant), 0.5)

        label = "fold %d (%d battles)" % (fold_index + 1, len(test_battles))
        for name in ("neural+ids", "neural-numeric", "hand-written", "hp-difference", "constant-0.5"):
            a, l, c = results[name]
            per_method.setdefault(name, []).append((a, l, c))
            print("%-18s %-24s %6d %8.3f %8.3f %6.3f" % (name, label, int(test_mask.sum()), a, l, c))

    print()
    print("mean over folds:")
    for name, values in per_method.items():
        arr = np.array(values, dtype=np.float64)
        print("%-18s auc %8.3f   logloss %8.3f   acc %6.3f" % (name, arr[:, 0].mean(), arr[:, 1].mean(), arr[:, 2].mean()))

    # Pick the neural variant by mean CV log-loss (lower is better). Log-loss punishes confident
    # wrong answers, which is how the ids embeddings fail on small data; AUC can look fine while
    # log-loss is bad. AUC is reported next to it.
    means = {
        name: np.array(values, dtype=np.float64).mean(axis=0)
        for name, values in per_method.items()
    }
    ids_auc, ids_ll = float(means["neural+ids"][0]), float(means["neural+ids"][1])
    num_auc, num_ll = float(means["neural-numeric"][0]), float(means["neural-numeric"][1])
    use_ids = ids_ll < num_ll
    selected = "neural+ids" if use_ids else "neural-numeric"
    print()
    print(
        "selected neural variant: %s (auc %.3f, logloss %.3f; numeric auc %.3f, logloss %.3f)"
        % (selected, means[selected][0], means[selected][1], num_auc, num_ll)
    )

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    selected_ll = float(means[selected][1])
    if out_path.is_file():
        old = torch.load(out_path, map_location="cpu", weights_only=False)
        old_name = "neural+ids" if (old.get("config") or {}).get("use_ids") else "neural-numeric"
        old_cv = (old.get("cv_mean") or {}).get(old_name)
        old_ll: Optional[float] = None
        if old.get("cv_protocol") == CV_PROTOCOL and old_cv:
            old_ll = float(old_cv[1])
            print(
                "existing model (%s, %s): auc %.3f, logloss %.3f"
                % (old_name, CV_PROTOCOL, old_cv[0], old_ll)
            )
            if selected_ll >= old_ll:
                print("new model has no lower log-loss; keeping existing %s" % out_path)
                return 0
            print("new model is better; replacing %s" % out_path)
        else:
            print(
                "existing model (%s) has no %s CV score; new logloss %.3f must beat always-0.5 (%.3f)"
                % (old_name, CV_PROTOCOL, selected_ll, float(np.log(2.0)))
            )
            if selected_ll >= float(np.log(2.0)):
                print("new model is not better than always 0.5; keeping existing %s" % out_path)
                return 0
            print("new model beats always 0.5; replacing %s" % out_path)

    # Final model on all rows (original and mirrored).
    model, mean, std = fit_model(
        numeric_aug, ids_aug, y_aug, battles_aug, use_ids=use_ids, seed=SEED
    )
    config = dict(DEFAULT_CONFIG)
    config["use_ids"] = use_ids
    torch.save(
        {
            "config": config,
            "selected": selected,
            "state_dict": model.state_dict(),
            "numeric_mean": mean.tolist(),
            "numeric_std": std.tolist(),
            "trained_rows": int(len(y_aug)),
            "trained_battles": int(len(set(battles.tolist()))),
            "cv_protocol": CV_PROTOCOL,
            "cv_mean": {name: [float(np.mean([v[i] for v in vals])) for i in range(3)] for name, vals in per_method.items()},
        },
        out_path,
    )
    print()
    print("saved final model to %s" % out_path)

    # Smoke check: load through the inference path and score the first state.
    evaluator = load_evaluator(str(out_path))
    sample_state = next(
        json.loads(line)["state"]
        for line in Path(args.data).read_text(encoding="utf-8").splitlines()
        if json.loads(line).get("kind") != "team_preview" and json.loads(line).get("state")
    )
    print("loaded model scores a sample state: %.3f (0..1 win probability)" % evaluator.score_state(sample_state))
    return 0


if __name__ == "__main__":
    sys.exit(main())
