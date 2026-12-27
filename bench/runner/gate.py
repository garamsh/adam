"""The gate: the only way from an agent to the model, and where the limits are held.

Each run gets its own address. The gate takes only the comparison's model, adds the
provider limit, refuses a call that could pass the run's limit or that of all runs,
passes the answer on as it comes, and counts its cost. The key stays here.
"""

import json
import secrets
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
from http.client import HTTPException, HTTPResponse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import NewType
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from runner import RunnerError
from runner.bound import Seen, input_bound
from runner.ledger import Ledger, RunName
from runner.prices import NOTHING, Prices, Usage, Usd

# What an agent's address carries to say which run it is.
Token = NewType("Token", str)

PROVIDER = {"only": ["Anthropic"], "allow_fallbacks": False}
PASSED_ON = ("anthropic-version", "anthropic-beta")
# The model's answers of one run that are kept to bound its later requests.
REMEMBERED = 8
UPSTREAM_TIMEOUT = 600
LARGEST_REQUEST = 32 * 1024 * 1024


@dataclass
class RunGate:
    """What the gate holds and has seen of one run."""

    run: RunName
    limit_usd: Usd
    refused_for_cost: bool = False
    # Calls since the last answered one that the model's API did not answer.
    unanswered: int = 0
    seen: list[Seen] = field(default_factory=list)
    in_flight: int = 0


@dataclass(frozen=True)
class Upstream:
    url: str
    key: str


class Gate(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(
        self,
        address: tuple[str, int],
        upstream: Upstream,
        ledger: Ledger,
        prices: Prices,
        total_limit_usd: Usd,
    ) -> None:
        super().__init__(address, Handler)
        self.upstream = upstream
        self.ledger = ledger
        self.prices = prices
        self.total_limit_usd = total_limit_usd
        self.runs: dict[Token, RunGate] = {}
        self.idle = threading.Condition()

    def open(self, run: RunName, limit_usd: Usd) -> Token:
        """The token in the address of a new run: /<token>/v1/messages."""
        token = Token(secrets.token_urlsafe(24))
        self.runs[token] = RunGate(run, limit_usd)
        return token

    def close(self, token: Token) -> RunGate:
        """Ends a run's address, after the calls still on their way are settled.

        An agent that was killed leaves its last call running, and the run's cost is
        not known before that call ends.
        """
        with self.idle:
            run = self.runs.pop(token)
            self.idle.wait_for(lambda: not run.in_flight)
        return run

    @contextmanager
    def calling(self, token: Token) -> Iterator[RunGate | None]:
        """The run of an address, held open for as long as one call of it lasts."""
        with self.idle:
            run = self.runs.get(token)
            if run is not None:
                run.in_flight += 1
        try:
            yield run
        finally:
            if run is not None:
                with self.idle:
                    run.in_flight -= 1
                    self.idle.notify_all()

    def serve_in_background(self) -> None:
        threading.Thread(target=self.serve_forever, daemon=True).start()


def events(answer: HTTPResponse) -> Iterator[tuple[bytes, dict[str, object] | None]]:
    """The lines of a streamed answer, with the object of each data line."""
    for line in answer:
        data = None
        if line.startswith(b"data:"):
            try:
                data = json.loads(line[5:])
            except ValueError:
                data = None
        yield line, data if isinstance(data, dict) else None


def reported_usage(event: dict[str, object]) -> object:
    message = event.get("message")
    if isinstance(message, dict):
        return message.get("usage")
    return event.get("usage")


class Handler(BaseHTTPRequestHandler):
    server: Gate
    # A streamed answer has no length, so the connection ends with it.
    protocol_version = "HTTP/1.0"

    def log_message(self, format: str, *args: object) -> None:
        """Silent: the address of a request holds the token of its run."""

    def do_POST(self) -> None:
        token, _, path = self.path.lstrip("/").partition("/")
        with self.server.calling(Token(token)) as run:
            self.serve(run, path)

    def serve(self, run: RunGate | None, path: str) -> None:
        if run is None or path.partition("?")[0] != "v1/messages":
            self.refuse(404, "not_found_error", "no such address")
            return
        length = int(self.headers.get("Content-Length") or 0)
        if not 0 < length <= LARGEST_REQUEST:
            self.refuse(400, "invalid_request_error", "no body, or one too large")
            return
        try:
            request = json.loads(self.rfile.read(length))
            self.relay(run, request)
        except (ValueError, RunnerError) as error:
            self.refuse(400, "invalid_request_error", str(error))

    def relay(self, run: RunGate, request: object) -> None:
        gate = self.server
        if not isinstance(request, dict):
            raise RunnerError("the request is not an object")
        if request.get("model") != gate.prices.model:
            raise RunnerError(f"only {gate.prices.model} is served here")
        output = request.get("max_tokens")
        if not isinstance(output, int) or output < 1:
            raise RunnerError("max_tokens is not a count")
        request["provider"] = PROVIDER
        bound = input_bound(request, run.seen)
        hour = '"ttl": "1h"' in json.dumps(request)
        most = gate.prices.most(bound, output, hour=hour)
        call = gate.ledger.reserve(run.run, most, run.limit_usd, gate.total_limit_usd)
        if call is None:
            run.refused_for_cost = True
            self.refuse(400, "invalid_request_error", "the cost limit is reached")
            return
        # Until the answer says otherwise, the call has cost all that was reserved.
        cost = most
        try:
            cost = self.forward(run, request, most)
        finally:
            gate.ledger.settle(run.run, call, cost)

    def forward(self, run: RunGate, request: dict[str, object], most: Usd) -> Usd:
        upstream = self.server.upstream
        headers = {
            name: self.headers[name] for name in PASSED_ON if name in self.headers
        }
        headers["Content-Type"] = "application/json"
        headers["Authorization"] = f"Bearer {upstream.key}"
        sent = Request(
            f"{upstream.url}/v1/messages", json.dumps(request).encode(), headers
        )
        try:
            answer = urlopen(sent, timeout=UPSTREAM_TIMEOUT)
        except HTTPError as error:
            # A refused request is not billed.
            run.unanswered += error.code == 429 or error.code >= 500
            with error:
                self.answer(error.code, error.headers.get_content_type(), error.read())
            return NOTHING
        except OSError:
            run.unanswered += 1
            self.refuse(502, "api_error", "the model's API did not answer")
            return NOTHING
        with answer:
            usage = self.copy(answer)
        if usage is None:
            run.unanswered += 1
            return most
        run.unanswered = 0
        run.seen = [*run.seen, Seen.of(request, usage.all_input)][-REMEMBERED:]
        return self.server.prices.cost(usage)

    def copy(self, answer: HTTPResponse) -> Usage | None:
        """Passes the answer on and returns its usage, or None when it was cut off.

        The answer is read to its end also when the agent has gone away, as after a
        kill, because the model bills it and its usage comes last.
        """
        kind = answer.headers.get_content_type()
        self.send_response(answer.status)
        self.send_header("Content-Type", kind)
        self.end_headers()
        usage, complete, listening = Usage(), False, True
        try:
            if kind == "text/event-stream":
                parts = events(answer)
            else:
                body = answer.read()
                parts = iter([(body, json.loads(body))])
                complete = True
            for chunk, event in parts:
                if event is not None:
                    reported = reported_usage(event)
                    if isinstance(reported, dict):
                        usage = usage.updated(reported)
                    complete = complete or event.get("type") == "message_stop"
                if listening:
                    try:
                        self.wfile.write(chunk)
                        self.wfile.flush()
                    except OSError:
                        listening = False
        except (OSError, HTTPException, ValueError):
            return None
        return usage if complete and usage.all_input else None

    def answer(self, status: int, kind: str, body: bytes) -> None:
        """No length is sent: the agent has the answer whole when the connection
        closes, and by then the call is settled.
        """
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.end_headers()
        self.wfile.write(body)

    def refuse(self, status: int, kind: str, message: str) -> None:
        error = {"type": "error", "error": {"type": kind, "message": message}}
        self.answer(status, "application/json", json.dumps(error).encode())
