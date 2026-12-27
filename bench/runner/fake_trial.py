"""A trial without a computer, for tests: it only calls the model through the gate."""

import json
from collections.abc import Callable
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from runner.trial import AgentEnd, Finished, Job


class FakeTrial:
    """Calls the model once, then ends with what `outcome` says for the job."""

    def __init__(
        self,
        gate_url: str,
        outcome: Callable[[Job], Finished] = lambda _: Finished(AgentEnd.DONE, 1, 1),
    ) -> None:
        self.gate_url = gate_url
        self.outcome = outcome

    def can_regrade(self, job: Job) -> bool:
        return False

    def regrade(self, job: Job) -> float | None:
        return None

    def stop(self) -> None:
        """Its one call ends by itself."""

    def run(self, job: Job) -> Finished:
        body = {
            "model": job.model,
            "max_tokens": 1_000,
            "messages": [{"role": "user", "content": str(job.run_id)}],
        }
        url = f"{self.gate_url}/{job.token}/v1/messages"
        try:
            with urlopen(Request(url, json.dumps(body).encode()), timeout=30) as answer:
                answer.read()
        except HTTPError as error:
            error.close()
        return self.outcome(job)
