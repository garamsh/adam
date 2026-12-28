"""The question before the first run: whether the model answers as the runs ask it.

One very small request goes through the gate, as an agent's does: with the model, the
provider and the effort of the comparison, which the gate puts on it, and with a tool.
Its cost is counted in the ledger. A key that is taken does not say this: an account
can refuse every request for the model.
"""

import json
import ssl
from datetime import UTC, datetime
from http.client import HTTPException
from typing import Protocol
from urllib.error import HTTPError
from urllib.request import HTTPSHandler, ProxyHandler, Request, build_opener

from runner import RunnerError
from runner.gate import RunGate, Token
from runner.ledger import RunName
from runner.prices import HAIKU_5_5, Usd

# The limit of the question, far above what it costs.
LIMIT = Usd(0.01)
ANSWERS_WITHIN = 120
QUESTION = {
    "model": HAIKU_5_5.model,
    "max_tokens": 64,
    "stream": True,
    "tools": [
        {
            "name": "done",
            "description": "Says that the work is done.",
            "input_schema": {"type": "object", "properties": {}},
        }
    ],
    "messages": [{"role": "user", "content": "Say ok."}],
}


class Asked(Protocol):
    def open(self, run: RunName, limit_usd: Usd) -> Token: ...

    def close(self, token: Token) -> RunGate: ...

    def reach(self) -> tuple[str, ssl.SSLContext | None]:
        """The gate's address as this process reaches it, and what to trust there."""
        ...


def ask_the_model(gate: Asked) -> None:
    """Raises, with what the provider said, when the model does not answer."""
    token = gate.open(RunName(f"check/{datetime.now(UTC).isoformat()}"), LIMIT)
    try:
        address, trusted = gate.reach()
        opener = build_opener(ProxyHandler({}), HTTPSHandler(context=trusted))
        sent = Request(f"{address}/{token}/v1/messages", json.dumps(QUESTION).encode())
        try:
            with opener.open(sent, timeout=ANSWERS_WITHIN) as answer:
                answer.read()
        except HTTPError as error:
            # What the provider said of it is in what the gate has seen.
            error.close()
        except (OSError, HTTPException) as error:
            raise RunnerError(f"the gate did not answer the check: {error}") from error
    finally:
        seen = gate.close(token)
    # With the budget spent no run would begin either, and the runs say so.
    if not seen.answered and not seen.refused_for_budget:
        said = seen.said or "nothing: the gate did not send the question on"
        raise RunnerError(
            f"the model did not answer the check, so no run begins. The provider "
            f"said: {said}"
        )
