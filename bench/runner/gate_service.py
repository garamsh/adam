"""The gate as the program of its own container: gate.py, steered over its input.

The container has no file or folder of the host. The first line of its input holds the
key, which stays in memory; after it the runner and the gate talk as `wire` says. The
runner opens and closes runs. The gate asks the runner to count each call before it is
sent and after its answer, so that the money is written where this container's end
cannot lose it. When the input ends, the runner is gone, and the gate ends too.
"""

import argparse
import os
import socket
import ssl
import sys
from collections.abc import Mapping

from runner import RunnerError, listeners
from runner.gate import Gate, Token, Upstream
from runner.ledger import Limit, RunName
from runner.prices import HAIKU_5_5, Usd
from runner.wire import Message, Wire, read_line, write_line

PORT = 8080
TLS_PORT = 8443


class Counted:
    """The runner's ledger, as the gate counts in it."""

    def __init__(self, wire: Wire) -> None:
        self.wire = wire

    def reserve(
        self, run: RunName, most: Usd, run_limit: Usd, total_limit: Usd
    ) -> int | Limit:
        answer = self.wire.ask(
            do="reserve",
            run=run,
            most_usd=most,
            run_limit_usd=run_limit,
            total_limit_usd=total_limit,
        )
        if "refused" in answer:
            return Limit(str(answer["refused"]))
        return int(str(answer["call"]))

    def settle(
        self, run: RunName, call: int, cost_usd: Usd, heard: Mapping[str, object]
    ) -> None:
        self.wire.ask(
            do="settle", run=run, call=call, cost_usd=cost_usd, heard=dict(heard)
        )


def tls_context(pem: str) -> ssl.SSLContext:
    """From a certificate and its key that are in memory alone."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    held = os.memfd_create("tls")
    try:
        os.write(held, pem.encode())
        context.load_cert_chain(f"/proc/self/fd/{held}")
    finally:
        os.close(held)
    return context


def answer(gate: Gate[Counted], asked: Message) -> Message:
    match asked:
        case {"do": "open", "run": str(run), "limit_usd": float(limit)}:
            return {"token": gate.open(RunName(run), Usd(limit))}
        case {"do": "close", "token": str(token)}:
            seen = gate.close(Token(token))
            return {
                "run": seen.run,
                "limit_usd": seen.limit_usd,
                "refused_for_cost": seen.refused_for_cost,
                "refused_for_budget": seen.refused_for_budget,
                "provider_failed": seen.provider_failed,
                "answered": seen.answered,
                "errors": seen.errors,
                "said": seen.said,
            }
        case {"do": "listen_tls", "pem": str(pem)}:
            gate.listen_tls(TLS_PORT, tls_context(pem))
            return {"port": TLS_PORT}
    # What was asked is not repeated: it can hold a key.
    raise RunnerError("the gate is not asked so")


def main() -> int:
    parser = argparse.ArgumentParser(prog="runner.gate_service", description=__doc__)
    parser.add_argument("--upstream", required=True)
    parser.add_argument("--total-limit", type=float, required=True)
    arguments = parser.parse_args()
    # The output is the runner's line; whatever else is printed goes to the errors.
    reading, writing = sys.stdin.buffer, sys.stdout.buffer
    sys.stdout = sys.stderr
    try:
        upstream = Upstream(arguments.upstream, str(read_line(reading)["key"]))
        upstream.check()
        wire = Wire(reading, writing)
        gate = Gate(
            ("0.0.0.0", PORT),
            upstream,
            Counted(wire),
            HAIKU_5_5,
            Usd(arguments.total_limit),
        )
        listeners.refuse_others(socket.gethostname(), {PORT})
    except (RunnerError, OSError, KeyError, ValueError) as error:
        write_line(writing, {"error": str(error)})
        return 2
    gate.serve_in_background()
    write_line(writing, {"ready": True})
    wire.serve(lambda asked: answer(gate, asked))
    # Calls still on their way stay counted in full by the runner.
    return 0


if __name__ == "__main__":
    sys.exit(main())
