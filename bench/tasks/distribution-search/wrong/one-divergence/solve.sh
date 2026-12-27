#!/bin/bash
# Meets the forward divergence and not the backward one.
python3 - <<'PY'
import numpy as np
n = 150000
low, high = 1 / n, 1 - 1e-12
for _ in range(200):
    p = (low + high) / 2
    divergence = p * np.log(p * n) + (1 - p) * np.log((1 - p) * n / (n - 1))
    low, high = (p, high) if divergence < 10 else (low, p)
dist = np.full(n, (1 - p) / (n - 1))
dist[0] = p
np.save("/app/dist.npy", dist)
PY
