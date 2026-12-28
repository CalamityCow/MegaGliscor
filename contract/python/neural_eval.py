"""Neural position evaluator: the model definition and the inference path.

One score per position: the predicted probability that `sides.one` (us) wins the battle.
`train_evaluator.py` trains it on encoded rows from `data/decisions.jsonl`; live play should
load the saved checkpoint through `load_evaluator` and call `evaluator.score_state(state)` with
the same contract state the feature encoder takes, so training and live see the same numbers.

The model is deliberately small: numeric features and categorical ids go in, one hidden layer,
one logit out. Categorical ids index a shared embedding table (0 = none gets the zero vector).
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional

import torch
import torch.nn as nn

import feature_encoder as fe

# Defaults, also written into every checkpoint so inference needs no other config.
DEFAULT_CONFIG: Dict[str, Any] = {
    "numeric_dim": fe.NUMERIC_DIM,
    "categorical_dim": fe.CATEGORICAL_DIM,
    "hash_buckets": fe.HASH_BUCKETS,
    "feature_version": fe.FEATURE_VERSION,
    "embed_dim": 4,
    "hidden": 32,
    "dropout": 0.2,
    "use_ids": True,
}


class EvaluatorNet(nn.Module):
    """Small MLP over the encoded state: numeric features plus optional id embeddings."""

    def __init__(
        self,
        numeric_dim: int = fe.NUMERIC_DIM,
        categorical_dim: int = fe.CATEGORICAL_DIM,
        hash_buckets: int = fe.HASH_BUCKETS,
        embed_dim: int = 4,
        hidden: int = 32,
        dropout: float = 0.2,
        use_ids: bool = True,
    ) -> None:
        super().__init__()
        self.use_ids = use_ids
        self.embedding = nn.Embedding(hash_buckets, embed_dim, padding_idx=0) if use_ids else None
        input_dim = numeric_dim + (categorical_dim * embed_dim if use_ids else 0)
        self.net = nn.Sequential(
            nn.Linear(input_dim, hidden),
            nn.ReLU(),
            nn.Dropout(dropout),
            nn.Linear(hidden, hidden // 2),
            nn.ReLU(),
            nn.Linear(hidden // 2, 1),
        )

    def forward(self, numeric: torch.Tensor, ids: Optional[torch.Tensor] = None) -> torch.Tensor:
        """Returns one logit per row (apply sigmoid for the win probability)."""
        if self.use_ids:
            assert ids is not None
            embedded = self.embedding(ids).reshape(numeric.shape[0], -1)
            features = torch.cat([numeric, embedded], dim=1)
        else:
            features = numeric
        return self.net(features).squeeze(-1)


class Evaluator:
    """Loaded model plus the saved numeric normalization; scores contract states."""

    def __init__(self, model: EvaluatorNet, numeric_mean: List[float], numeric_std: List[float]) -> None:
        self.model = model
        self.model.eval()
        self.numeric_mean = torch.tensor(numeric_mean, dtype=torch.float32)
        self.numeric_std = torch.tensor(numeric_std, dtype=torch.float32)

    def _numeric_tensor(self, numeric: List[float]) -> torch.Tensor:
        raw = torch.tensor(numeric, dtype=torch.float32)
        return (raw - self.numeric_mean) / self.numeric_std

    def score_encoded(self, vector: List[float]) -> float:
        """Win probability for one encoded feature vector."""
        numeric, ids = fe.split_features(vector)
        numeric_t = self._numeric_tensor(numeric).unsqueeze(0)
        ids_t = torch.tensor([ids], dtype=torch.long)
        with torch.no_grad():
            logit = self.model(numeric_t, ids_t if self.model.use_ids else None)
        return float(torch.sigmoid(logit).item())

    def score_state(self, state: Dict[str, Any]) -> float:
        """Win probability for one BattleStateV1 dict, from `sides.one`'s point of view."""
        return self.score_encoded(fe.encode_state(state))


def load_evaluator(path: str) -> Evaluator:
    """Loads a checkpoint saved by `train_evaluator.py`."""
    checkpoint = torch.load(path, map_location="cpu", weights_only=False)
    config = checkpoint["config"]
    if config["feature_version"] != fe.FEATURE_VERSION:
        raise ValueError(
            "checkpoint was trained with feature version %r, encoder is %r"
            % (config["feature_version"], fe.FEATURE_VERSION)
        )
    if config["numeric_dim"] != fe.NUMERIC_DIM or config["categorical_dim"] != fe.CATEGORICAL_DIM:
        raise ValueError("checkpoint feature dimensions do not match the encoder")
    model = EvaluatorNet(
        numeric_dim=config["numeric_dim"],
        categorical_dim=config["categorical_dim"],
        hash_buckets=config["hash_buckets"],
        embed_dim=config["embed_dim"],
        hidden=config["hidden"],
        dropout=config["dropout"],
        use_ids=config["use_ids"],
    )
    model.load_state_dict(checkpoint["state_dict"])
    return Evaluator(model, checkpoint["numeric_mean"], checkpoint["numeric_std"])
