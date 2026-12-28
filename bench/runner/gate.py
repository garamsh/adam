"""The gate: the only way from an agent to the model, and where the limits are held.

Each run gets its own address. The gate takes only the comparison's model, adds the
provider limit, refuses a call of a run that has spent its limit and a call that could
pass the limit of all runs, passes the answer on as it comes, and counts its cost.
The key stays here: nothing that goes to an agent holds it.
"""

import contextlib
import json
import re
import secrets
import socket
import ssl
import threading
import time
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import asdict, dataclass, field
from http.client import HTTPException, HTTPResponse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import NewType
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from runner import RunnerError
from runner.allowed import Refused, check
from runner.bound import Seen, input_bound
from runner.ledger import Counting, Limit, RunName
from runner.prices import EFFORT, NOTHING, PROVIDER, Prices, Usage, Usd

# What an agent's address carries to say which run it is.
Token = NewType("Token", str)

PASSED_ON = ("anthropic-version", "anthropic-beta")
# The model's answers of one run that are kept to bound its later requests.
REMEMBERED = 8
UPSTREAM_TIMEOUT = 600
LARGEST_REQUEST = 32 * 1024 * 1024
# A key is one word of these signs, so that no text written of it can differ from it.
KEY_SIGNS = r"[A-Za-z0-9_.-]+"
# The answers of the model's API that say it did no work, besides the 4xx.
NOT_BEGUN = (503, 529)
# The 4xx that are of the provider's side: the key, the money, the account, the model or
# the load. Every other 4xx says that the request was wrong, which is the agent's.
OF_THE_PROVIDER = (401, 402, 403, 404, 408, 429)
# How much of what the provider said of an error is kept.
SAID_WITHIN = 500
# The most that is kept of the word an answer ended with.
STOP_WITHIN = 40
# How long the check of the key waits.
CHECK_TIMEOUT = 30


@dataclass
class RunGate:
    """What the gate holds and has seen of one run."""

    run: RunName
    limit_usd: Usd
    # A call was refused because the run had spent its limit, or because the budget
    # of all runs could not take it, which is not the agent's doing.
    refused_for_cost: bool = False
    refused_for_budget: bool = False
    # Whether the last error since the last answered call was of the provider's side.
    provider_failed: bool = False
    # Calls that were answered, and calls that ended in an error of any kind.
    answered: int = 0
    errors: int = 0
    # What was said of the last error, by the provider or by the gate.
    said: str = ""
    seen: list[Seen] = field(default_factory=list)
    in_flight: int = 0

    @property
    def never_answered(self) -> bool:
        """Whether the model was asked and answered not once."""
        return not self.answered and self.errors > 0

    def failed(self, said: str, *, of_the_provider: bool) -> None:
        self.errors += 1
        self.provider_failed = of_the_provider
        self.said = said


@dataclass(frozen=True)
class Upstream:
    url: str
    key: str = field(repr=False)

    def __post_init__(self) -> None:
        # One line and the key alone: `NAME=key` would be sent as it is, and refused.
        object.__setattr__(self, "key", self.key.removesuffix("\n").removesuffix("\r"))
        if not re.fullmatch(KEY_SIGNS, self.key):
            raise RunnerError("the model's key is not one line that holds the key only")

    def check(self) -> None:
        """Asks what the key is, which costs nothing. Raises when it is not taken."""
        headers = {"Authorization": f"Bearer {self.key}"}
        try:
            with urlopen(
                Request(f"{self.url}/v1/key", headers=headers), timeout=CHECK_TIMEOUT
            ):
                return
        except HTTPError as error:
            error.close()
            said = f"answered {error.code}"
        except (OSError, HTTPException, ValueError) as error:
            said = f"did not answer: {type(error).__name__}"
        raise RunnerError(f"the key was not checked: the model's API {said}")

    def hidden(self, text: bytes) -> bytes:
        return text.replace(self.key.encode(), b"[the key]")


class Gate[L: Counting](ThreadingHTTPServer):
    daemon_threads = True

    def __init__(
        self,
        address: tuple[str, int],
        upstream: Upstream,
        ledger: L,
        prices: Prices,
        total_limit_usd: Usd,
    ) -> None:
        super().__init__(address, Handler)
        self.upstream = upstream
        self.ledger = ledger
        self.prices = prices
        self.total_limit_usd = total_limit_usd
        self.runs: dict[Token, RunGate] = {}
        self.tls: socket.socket | None = None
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

    def listen_tls(self, port: int, context: ssl.SSLContext) -> None:
        """Serves the same addresses over TLS too, on a port of their own."""
        server = socket.create_server(("0.0.0.0", port))

        def accept() -> None:
            with server:
                while True:
                    try:
                        connection, address = server.accept()
                        # The handshake is made by the thread that serves it.
                        wrapped = context.wrap_socket(
                            connection,
                            server_side=True,
                            do_handshake_on_connect=False,
                        )
                    except OSError:
                        return
                    self.process_request(wrapped, address)

        self.tls = server
        threading.Thread(target=accept, daemon=True).start()

    def server_close(self) -> None:
        if self.tls:
            # Wakes the thread that waits on it.
            with contextlib.suppress(OSError):
                self.tls.shutdown(socket.SHUT_RDWR)
        super().server_close()

    def shutdown_request(self, request: object) -> None:
        if isinstance(request, ssl.SSLSocket):
            # Says that the answer is whole: without it a cut answer looks the same.
            with contextlib.suppress(OSError, ValueError):
                request.settimeout(1)
                request.unwrap()
        super().shutdown_request(request)  # type: ignore[arg-type]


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


def never_sent(error: BaseException) -> bool:
    """Whether the request surely did not reach the model's API."""
    return isinstance(error, URLError) and isinstance(
        error.reason, ConnectionRefusedError | socket.gaierror
    )


def stop_reason(event: dict[str, object]) -> str | None:
    """The word the answer ended with, where this part of it says one."""
    delta = event.get("delta")
    said = (delta if isinstance(delta, dict) else event).get("stop_reason")
    return said[:STOP_WITHIN] if isinstance(said, str) else None


def reported_usage(event: dict[str, object]) -> object:
    message = event.get("message")
    if isinstance(message, dict):
        return message.get("usage")
    return event.get("usage")


class Handler(BaseHTTPRequestHandler):
    server: Gate[Counting]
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
        try:
            length = int(self.headers.get("Content-Length") or 0)
            if not 0 < length <= LARGEST_REQUEST:
                raise Refused("no body, or one too large")
            request = check(json.loads(self.rfile.read(length)))
        except Refused as error:
            self.refuse_request(run, str(error))
            return
        except (ValueError, RecursionError):
            self.refuse_request(run, "the request cannot be read")
            return
        self.relay(run, request)

    def refuse_request(self, run: RunGate, why: str) -> None:
        """Refuses what the agent asked, which is its own error."""
        run.failed(f"400 the gate refused: {why}", of_the_provider=False)
        self.refuse(400, "invalid_request_error", why)

    def relay(self, run: RunGate, request: dict[str, object]) -> None:
        gate = self.server
        # Whatever was asked for, the one model and the one provider answer.
        request["model"] = gate.prices.model
        request["provider"] = PROVIDER
        asked = request.get("output_config")
        request["output_config"] = {
            **(asked if isinstance(asked, dict) else {}),
            "effort": EFFORT,
        }
        bound = input_bound(request, run.seen)
        output = int(str(request["max_tokens"]))
        most = gate.prices.most(bound, output, hour=False)
        call = gate.ledger.reserve(run.run, most, run.limit_usd, gate.total_limit_usd)
        if call is Limit.RUN:
            run.refused_for_cost = True
            self.refuse(400, "invalid_request_error", "the cost limit is reached")
            return
        if call is Limit.TOTAL:
            run.refused_for_budget = True
            self.refuse(400, "invalid_request_error", "the budget of all runs is spent")
            return
        # Until the answer says otherwise, the call has cost all that was reserved.
        cost = most
        # What is kept of the answer beside its cost, to tell afterwards how it went.
        heard: dict[str, object] = {}
        began = time.monotonic()
        try:
            cost = self.forward(run, request, most, heard)
        finally:
            heard["seconds"] = round(time.monotonic() - began, 3)
            gate.ledger.settle(run.run, call, cost, heard)

    def forward(
        self,
        run: RunGate,
        request: dict[str, object],
        most: Usd,
        heard: dict[str, object],
    ) -> Usd:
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
            # A refused request is not billed. A server that failed on the way may
            # have had the model's work done and billed.
            free = error.code < 500 or error.code in NOT_BEGUN
            heard["status"] = error.code
            with error:
                body = error.read()
                said = upstream.hidden(body)[:SAID_WITHIN].decode(errors="replace")
                wrong_request = 400 <= error.code < 500
                run.failed(
                    f"{error.code} {said}",
                    of_the_provider=not wrong_request or error.code in OF_THE_PROVIDER,
                )
                self.answer(error.code, error.headers.get_content_type(), body)
            return NOTHING if free else most
        except (OSError, HTTPException, ValueError) as error:
            run.failed(f"no answer: {type(error).__name__}", of_the_provider=True)
            self.refuse(502, "api_error", "the model's API did not answer")
            return NOTHING if never_sent(error) else most
        with answer:
            usage = self.copy(answer, heard)
        if usage is None:
            run.failed("the answer was cut off", of_the_provider=True)
            return most
        run.provider_failed = False
        run.answered += 1
        run.seen = [*run.seen, Seen.of(request, usage.all_input)][-REMEMBERED:]
        return self.server.prices.cost(usage)

    def copy(self, answer: HTTPResponse, heard: dict[str, object]) -> Usage | None:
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
                    stop = stop_reason(event)
                    if stop is not None:
                        heard["stop"] = stop
                    reported = reported_usage(event)
                    if isinstance(reported, dict):
                        usage = usage.updated(reported)
                    complete = complete or event.get("type") == "message_stop"
                if listening:
                    try:
                        self.wfile.write(self.server.upstream.hidden(chunk))
                        self.wfile.flush()
                    except OSError:
                        listening = False
        except (OSError, HTTPException, ValueError, RunnerError):
            complete = False
        # Of a cut answer too: as far as it came.
        whole = complete and bool(usage.all_input)
        heard.update(usage=asdict(usage), whole=whole, agent_left=not listening)
        return usage if whole else None

    def answer(self, status: int, kind: str, body: bytes) -> None:
        """No length is sent: the agent has the answer whole when the connection
        closes, and by then the call is settled.
        """
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.end_headers()
        self.wfile.write(self.server.upstream.hidden(body))

    def refuse(self, status: int, kind: str, message: str) -> None:
        error = {"type": "error", "error": {"type": kind, "message": message}}
        self.answer(status, "application/json", json.dumps(error).encode())
