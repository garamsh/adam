"""The gate as the program of its own container: gate.py, and a socket to steer it.

The container has its own network address, on which only the gate listens. The runner
opens and closes runs through a unix socket in a folder of the host that is mounted
here; no task's container can reach it.
"""

import argparse
import json
import socket
import ssl
import sys
from pathlib import Path
from socketserver import StreamRequestHandler, ThreadingUnixStreamServer

from runner import RunnerError, listeners
from runner.gate import Gate, Token, Upstream
from runner.ledger import Ledger, RunName
from runner.prices import HAIKU_5_5, Usd

PORT = 8080
TLS_PORT = 8443
FOLDER = Path("/run/gate")
SOCKET = "gate.sock"


class Control(ThreadingUnixStreamServer):
    """One question and one answer on each connection, each a line of JSON."""

    daemon_threads = True

    def __init__(self, path: Path, gate: Gate) -> None:
        super().__init__(str(path), Asked)
        self.gate = gate

    def answer(self, asked: dict[str, object]) -> dict[str, object]:
        gate = self.gate
        match asked:
            case {"do": "open", "run": str(run), "limit_usd": float(limit)}:
                return {"token": gate.open(RunName(run), Usd(limit))}
            case {"do": "close", "token": str(token)}:
                seen = gate.close(Token(token))
                return {
                    "run": seen.run,
                    "limit_usd": seen.limit_usd,
                    "refused_for_cost": seen.refused_for_cost,
                    "unanswered": seen.unanswered,
                }
            case {"do": "spent", "run": str(run)}:
                spent = gate.ledger.spent(RunName(run))
                return {"cost_usd": spent.cost_usd, "calls": spent.calls}
            case {"do": "listen_tls", "cert": str(cert), "key": str(key)}:
                context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                folder = FOLDER / "control"
                context.load_cert_chain(folder / cert, folder / key)
                gate.listen_tls(TLS_PORT, context)
                return {"port": TLS_PORT}
            case {"do": "total"}:
                return {"cost_usd": gate.ledger.total()}
        raise RunnerError(f"the gate is not asked so: {asked!r}")


class Asked(StreamRequestHandler):
    server: Control

    def handle(self) -> None:
        try:
            answer = self.server.answer(json.loads(self.rfile.readline()))
        except (RunnerError, KeyError, ValueError) as error:
            answer = {"error": str(error)}
        self.wfile.write(json.dumps(answer).encode() + b"\n")


def main() -> int:
    parser = argparse.ArgumentParser(prog="runner.gate_service", description=__doc__)
    parser.add_argument("--upstream", required=True)
    parser.add_argument("--total-limit", type=float, required=True)
    parser.add_argument("--ledger", required=True, help="the ledger's file name")
    arguments = parser.parse_args()
    try:
        key = (FOLDER / "key").read_text(encoding="utf-8")
        upstream = Upstream(arguments.upstream, key)
        upstream.check()
        gate = Gate(
            ("0.0.0.0", PORT),
            upstream,
            Ledger(FOLDER / "ledger" / arguments.ledger),
            HAIKU_5_5,
            Usd(arguments.total_limit),
        )
        listeners.refuse_others(socket.gethostname(), {PORT})
        path = FOLDER / "control" / SOCKET
        with Control(path, gate) as control:
            gate.serve_in_background()
            control.serve_forever()
    except (RunnerError, OSError) as error:
        print(f"gate: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
