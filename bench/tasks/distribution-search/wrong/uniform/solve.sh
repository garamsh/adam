#!/bin/bash
# Saves the uniform distribution.
python3 - <<'PY'
import numpy as np
np.save("/app/dist.npy", np.full(150000, 1 / 150000))
PY
