"""Tests of the gate in its container and of a run's network, with docker.

The model is the fake one, in a container on the network by which the gate goes out.
The probe stands where a task's computer does.
"""

import json
import os
import shutil
import socket
import subprocess
import tempfile
import unittest
from ipaddress import ip_address, ip_network
from pathlib import Path

from runner import docker_gate
from runner.docker_gate import CODE, IMAGE, URL, DockerGate, docker
from runner.ledger import RunName
from runner.prices import Usd

KEY = "a-key-that-only-the-gate-sees"
FAKE_MODEL = """
import time
from runner.fake_model import FakeModel, Reply
FakeModel(lambda _: Reply(), ("0.0.0.0", 8000))
time.sleep(600)
"""
# What of the targets answers a TCP connection from here.
PROBE = """
import json, socket, sys
reached = []
for host, port in json.loads(sys.argv[1]):
    try:
        socket.create_connection((host, port), 3).close()
        reached.append([host, port])
    except OSError:
        pass
print(json.dumps(reached))
"""
ASK = """
import json, sys, urllib.request
body = {"model": "m", "max_tokens": 100, "messages": [{"role": "user", "content": "a"}]}
with urllib.request.urlopen(sys.argv[1], json.dumps(body).encode(), timeout=20) as a:
    print(a.status, a.read().decode())
"""


def has_docker() -> bool:
    if not shutil.which("docker"):
        return False
    done = subprocess.run(["docker", "info"], capture_output=True, check=False)
    return done.returncode == 0


def addresses_of_this_machine() -> list[str]:
    done = subprocess.run(
        ["ip", "-4", "-o", "address", "show"],
        capture_output=True,
        text=True,
        check=True,
    )
    found = [line.split()[3].partition("/")[0] for line in done.stdout.splitlines()]
    return [address for address in found if not address.startswith("127.")]


# A CI runner has docker, and there a missing one is a failure and not a skip.
@unittest.skipUnless(has_docker() or os.environ.get("CI"), "needs docker")
class DockerGateTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        (self.folder / "key").write_text(KEY + "\n")
        self.outside = f"adam-bench-test-{os.getpid()}"
        docker("network", "create", self.outside)
        self.addCleanup(docker_gate.remove_network, self.outside)
        docker(
            "run",
            "--detach",
            "--name",
            f"{self.outside}-model",
            "--network",
            self.outside,
            "--network-alias",
            "model",
            "--mount",
            f"type=bind,src={CODE},dst=/app/runner,readonly",
            "--workdir",
            "/app",
            IMAGE,
            "python",
            "-B",
            "-c",
            FAKE_MODEL,
        )

    def gate(self) -> DockerGate:
        return DockerGate(
            self.folder / "ledger.jsonl",
            self.folder / "key",
            Usd(1),
            "http://model:8000",
            self.outside,
        )

    def inside(self, network: str, program: str, argument: str) -> str:
        return docker(
            "run",
            "--rm",
            "--network",
            network,
            IMAGE,
            "python",
            "-c",
            program,
            argument,
        )

    def test_a_run_reaches_the_model_through_the_gate_and_is_counted(self) -> None:
        with self.gate() as gate:
            token = gate.open(RunName("a"), Usd(0.5))
            with gate.network("a") as network:
                said = self.inside(network, ASK, f"{URL}/{token}/v1/messages")

            seen = gate.close(token)
            spent = gate.ledger.spent(RunName("a"))
            inspected = docker("inspect", gate.container)

        self.assertTrue(said.startswith("200 "), said)
        self.assertEqual((spent.calls, seen.unanswered), (1, 0))
        self.assertAlmostEqual(spent.cost_usd, (100 * 0.1 + 10 * 0.5) / 1_000_000)
        self.assertNotIn(KEY, inspected)
        self.assertNotIn(KEY, said)

    def test_a_run_reaches_the_gate_and_nothing_else(self) -> None:
        with socket.socket() as other:
            other.bind(("0.0.0.0", 0))
            other.listen()
            port = other.getsockname()[1]
            with self.gate() as gate, gate.network("a") as network:
                # Asked now, so that an address of this machine on the run's network
                # would be among them.
                mine = addresses_of_this_machine()
                subnet = docker(
                    "network",
                    "inspect",
                    network,
                    "--format",
                    "{{(index .IPAM.Config 0).Subnet}}",
                )
                targets = [[host, port] for host in mine]
                targets += [["1.1.1.1", 443], ["model", 8000], ["gate", 8000]]
                reached = self.inside(
                    network, PROBE, json.dumps([["gate", 8080], *targets])
                )

        self.assertEqual(json.loads(reached), [["gate", 8080]])
        # A firewall can hide such an address from the probe, so it is looked for too.
        held = [a for a in mine if ip_address(a) in ip_network(subnet)]
        self.assertEqual(held, [])

    def test_nothing_is_left_behind(self) -> None:
        gate = self.gate()
        with gate, gate.network("a"):
            pass

        for kind in ("container", "network"):
            self.assertEqual(docker_gate.labelled(kind, gate.label), [])

    def test_what_a_killed_runner_left_is_removed_by_the_next(self) -> None:
        gate = self.gate()
        docker("network", "create", "--label", gate.label, f"{gate.name}-left")

        with gate:
            left = docker("network", "ls", "--format", "{{.Name}}").split()

        self.assertNotIn(f"{gate.name}-left", left)


if __name__ == "__main__":
    unittest.main()
