"""Tests of the gate in its container and of a run's network, with docker.

The model is the fake one, in a container on the network by which the gate goes out.
The probe stands where a task's computer does.
"""

import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from ipaddress import ip_address, ip_network
from pathlib import Path

from judge.records import Agent, RunId
from runner import RunnerError, docker_gate, preflight
from runner.docker_gate import CODE, IMAGE, URL, DockerGate, docker, gate_image
from runner.harbor_trial import HarborTrial
from runner.ledger import RunName
from runner.prices import HAIKU_5_5, Usd
from runner.relay import Relay
from runner.trial import AgentEnd, Job

KEY = "a-key-that-only-the-gate-sees"
# Says when it is asked, and answers after the seconds it is given.
FAKE_MODEL = """
import sys, time
from runner.fake_model import FakeModel, Reply
def reply(_):
    print("asked", flush=True)
    time.sleep(float(sys.argv[2]))
    return Reply(status=int(sys.argv[3]))
model = FakeModel(reply, ("0.0.0.0", 8000))
model.key_status = int(sys.argv[1])
time.sleep(600)
"""
# Which of the places that a process can read hold the word on its input.
HOLDS = """
import os, sys
word = sys.stdin.read().encode()
found = []
def look(path):
    try:
        with open(path, "rb") as file:
            if word in file.read(1 << 24):
                found.append(path)
    except OSError:
        pass
for process in os.listdir("/proc"):
    if process.isdigit():
        look(f"/proc/{process}/environ")
        look(f"/proc/{process}/cmdline")
for top, folders, files in os.walk("/"):
    if top == "/":
        folders[:] = [f for f in folders if f not in ("proc", "sys", "dev")]
    for name in files:
        path = os.path.join(top, name)
        if os.path.isfile(path) and not os.path.islink(path):
            look(path)
print(found)
"""
# A runner that only holds its gate, to be killed.
HOLDING = """
import sys, time
from pathlib import Path
from runner.docker_gate import DockerGate
from runner.prices import Usd
ledger, key, outside = sys.argv[1:]
with DockerGate(Path(ledger), Path(key), Usd(1), "http://model:8000", outside):
    print("held", flush=True)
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
LISTENS = "import socket; socket.create_connection(('127.0.0.1', 8000), 1)"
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


def asking_from(network: str) -> list[str]:
    """The words that ask the model, as a task's computer, at the address given last."""
    words = ["docker", "run", "--rm", "--network", network, IMAGE]
    return [*words, "python", "-c", ASK]


# A task with all that a task of the comparison can have: a tool server beside its
# computer, and a test that runs in a computer of its own. It does nothing but wait.
TASK = {
    "instruction.md": "Do nothing.\n",
    "task.toml": """
schema_version = "1.1"
artifacts = [{ source = "/app" }]
[task]
name = "adam-bench/confined-task"
[metadata]
kind = "tool-server"
[agent]
timeout_sec = 600
[verifier]
timeout_sec = 600
environment_mode = "separate"
[environment]
build_timeout_sec = 600
network_mode = "allowlist"
allowed_hosts = ["toolserver"]
""",
    "environment/Dockerfile": f"FROM {IMAGE}\nWORKDIR /app\n",
    "environment/docker-compose.yaml": f"""
services:
  main:
    depends_on:
      toolserver:
        condition: service_started
  toolserver:
    image: {IMAGE}
    command: ["sleep", "600"]
    networks: [default]
""",
    "tests/Dockerfile": f"FROM {IMAGE}\nCOPY test.sh /tests/test.sh\n",
    "tests/test.sh": "sleep 3\necho 1 > /logs/verifier/reward.txt\n",
}


class Idle(HarborTrial):
    """Harbor as a run starts it, with its own agent that does nothing."""

    def command(
        self, job: Job, folder: Path, name: str, network: str | None = None
    ) -> list[str]:
        words = super().command(job, folder, name, network)
        words[words.index("--agent") + 1] = "nop"
        del words[words.index("--ak") :]
        return words


def beyond_its_bounds(container: dict[str, object]) -> list[str]:
    """What of this machine a container has that no container of a run may have."""
    host = container["HostConfig"]
    mounts = [*container["Mounts"], *(host.get("Mounts") or [])]  # type: ignore
    found = [f"bind {m}" for m in mounts if m.get("Type") == "bind"]
    found += [f"bind {bind}" for bind in host.get("Binds") or []]  # type: ignore
    found += [f"socket {m}" for m in mounts if "docker.sock" in str(m)]
    found += ["privileged"] if host["Privileged"] else []  # type: ignore
    found += [
        f"{namespace} of the host"
        for namespace in ("NetworkMode", "PidMode", "IpcMode", "UsernsMode")
        if host[namespace] == "host"  # type: ignore
    ]
    found += [f"device {device}" for device in host.get("Devices") or []]  # type: ignore
    added = set(host.get("CapAdd") or [])  # type: ignore
    # Harbor's own container that holds a task's network to the hosts it allows.
    allowed = {"CAP_NET_ADMIN", "CAP_NET_RAW", "NET_ADMIN", "NET_RAW"}
    found += [f"capability {one}" for one in added - allowed]
    return found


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
        self.addCleanup(docker, "rm", "--force", f"{self.outside}-model")
        self.start_model()

    def start_model(
        self, key_status: int = 200, delay: float = 0, status: int = 200
    ) -> None:
        words = ["run", "--detach", "--name", f"{self.outside}-model"]
        words += ["--network", self.outside, "--network-alias", "model"]
        words += ["--workdir", "/app", gate_image(), "python", "-B", "-c"]
        docker(*words, FAKE_MODEL, str(key_status), str(delay), str(status))
        self.model_listens()

    def model_listens(self) -> None:
        for _ in range(100):
            done = subprocess.run(
                ["docker", "exec", f"{self.outside}-model", "python", "-c", LISTENS],
                capture_output=True,
                check=False,
            )
            if done.returncode == 0:
                return
            time.sleep(0.1)
        self.fail("the fake model did not start")

    def stays(self, name: str, *words: str) -> str:
        """A container that only stays up, removed after the test."""
        docker("run", "--detach", "--name", name, *words, IMAGE, "sleep", "600")
        self.addCleanup(
            subprocess.run,
            ["docker", "rm", "--force", name],
            capture_output=True,
            check=False,
        )
        return name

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
        self.assertEqual((spent.calls, seen.provider_failed), (1, False))
        self.assertAlmostEqual(spent.cost_usd, (100 * 0.1 + 10 * 0.5) / 1_000_000)
        self.assertNotIn(KEY, inspected)
        self.assertNotIn(KEY, said)

    def test_the_key_is_nowhere_but_in_the_gates_memory(self) -> None:
        with self.gate() as gate:
            image = gate_image()
            seen = [
                docker("inspect", gate.container),
                docker("image", "inspect", image),
                docker("history", "--no-trunc", image),
            ]
            found = subprocess.run(
                ["docker", "exec", "-i", gate.container, "python", "-c", HOLDS],
                input=KEY,
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()
            logging = docker(
                "inspect", gate.container, "--format", "{{.HostConfig.LogConfig.Type}}"
            )

        for text in seen:
            self.assertNotIn(KEY, text)
        self.assertEqual(found, "[]")
        self.assertEqual(logging, "none")

    def test_the_gate_has_no_file_or_folder_of_this_machine(self) -> None:
        with self.gate() as gate:
            mounts = docker("inspect", gate.container, "--format", "{{json .Mounts}}")

        self.assertEqual(json.loads(mounts), [])

    def test_no_container_of_a_run_has_this_machines_files_or_more(self) -> None:
        task = self.folder / "confined-task"
        for name, text in TASK.items():
            (task / name).parent.mkdir(parents=True, exist_ok=True)
            (task / name).write_text(text)
        gate = self.gate()
        since = str(int(time.time()))
        words = ["docker", "events", "--since", since, "--format", "{{.Actor.ID}}"]
        words += ["--filter", "type=container", "--filter", "event=create"]
        seen: dict[str, list[str]] = {}

        def look(events: subprocess.Popen[str]) -> None:
            assert events.stdout
            for line in events.stdout:
                done = subprocess.run(
                    ["docker", "inspect", line.strip()],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                if done.returncode != 0:
                    continue
                (container,) = json.loads(done.stdout)
                labels = container["Config"]["Labels"] or {}
                project = labels.get("com.docker.compose.project", "")
                if project.startswith(f"{task.name}__"):
                    what = f"task {labels['com.docker.compose.service']}"
                    what += " of the test" if "verifier" in project else ""
                elif f"{docker_gate.LABEL}={gate.name}" == gate.label and (
                    labels.get(docker_gate.LABEL) == gate.name
                ):
                    what = container["Name"].removeprefix(f"/{gate.name}-")
                else:
                    continue
                seen[what] = beyond_its_bounds(container)

        with subprocess.Popen(words, stdout=subprocess.PIPE, text=True) as events:
            looking = threading.Thread(target=look, args=(events,))
            looking.start()
            try:
                with gate, Relay(f"{gate.name}-relay", gate.label, {"door": 9}):
                    token = gate.open(RunName("a"), Usd(0.5))
                    trial = Idle(
                        1,
                        self.folder / "jobs",
                        URL,
                        self.folder / "no-binary",
                        networks=gate,
                    )
                    run_id = RunId(task.name, 0, 1, Agent.CLAUDE_CODE)
                    done = trial.run(
                        Job(run_id, task, 600, "0", HAIKU_5_5.model, token)
                    )
                    gate.close(token)
                # The events of what was made last are on their way.
                time.sleep(2)
            finally:
                events.kill()
                looking.join()

        self.assertEqual((done.agent, done.reward), (AgentEnd.DONE, 1.0))
        # All of them were looked at, and none has more than it may.
        computer = ["task main", "task harbor-docker-egress-control-sidecar"]
        wanted = {"gate", "relay", "task toolserver", *computer}
        wanted |= {f"{one} of the test" for one in computer}
        self.assertLessEqual(wanted, set(seen))
        self.assertEqual({what: found for what, found in seen.items() if found}, {})

    def test_no_task_asks_for_more_of_the_machine(self) -> None:
        asks = re.compile(
            r"^\s*-?\s*(volumes|volumes_from|privileged|cap_add|devices|pid|ipc"
            r"|network_mode|security_opt)\s*:|docker\.sock",
            re.MULTILINE,
        )
        bench = CODE.parent
        found = sorted(bench.glob("*/*/environment/docker-compose.yaml"))

        self.assertTrue(found)
        for compose in found:
            self.assertIsNone(asks.search(compose.read_text()), compose)

    def test_the_most_of_a_call_stays_counted_when_the_gate_dies(self) -> None:
        docker("rm", "--force", f"{self.outside}-model")
        self.start_model(delay=60)
        with self.gate() as gate:
            token = gate.open(RunName("a"), Usd(0.5))
            with gate.network("a") as network:
                words = [*asking_from(network), f"{URL}/{token}/v1/messages"]
                with subprocess.Popen(
                    words, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
                ) as asking:
                    self.until(lambda: "asked" in self.model_said())
                    # The model has the request, and the ledger has its most already.
                    lines = (self.folder / "ledger.jsonl").read_text().splitlines()
                    docker("kill", gate.container)
                    asking.wait(60)

            self.assertEqual([json.loads(n)["event"] for n in lines], ["reserve"])
            most = Usd(json.loads(lines[0])["cost_usd"])
            self.assertGreater(most, 0)
            self.assertEqual(gate.ledger.total(), most)
            with self.assertRaisesRegex(RunnerError, "gone"):
                gate.close(token)

        # The next runner counts from there, not from nothing.
        again = self.gate()
        again.total_limit_usd = most
        with again:
            self.assertEqual(again.ledger.total(), most)
            token = again.open(RunName("b"), Usd(0.5))
            with again.network("b") as network:
                refused = subprocess.run(
                    [*asking_from(network), f"{URL}/{token}/v1/messages"],
                    capture_output=True,
                    text=True,
                    check=False,
                )
            self.assertIn("HTTP Error 400", refused.stderr)
            self.assertTrue(again.close(token).refused_for_budget)

    def test_a_gate_whose_runner_is_killed_ends(self) -> None:
        gate = self.gate()
        words = [sys.executable, "-c", HOLDING, str(self.folder / "ledger.jsonl")]
        words += [str(self.folder / "key"), self.outside]
        with subprocess.Popen(
            words, cwd=CODE.parent, stdout=subprocess.PIPE, text=True
        ) as runner:
            self.addCleanup(gate.sweep)
            assert runner.stdout
            self.assertEqual(runner.stdout.readline(), "held\n")
            runner.send_signal(signal.SIGKILL)

        running = ["inspect", gate.container, "--format", "{{.State.Running}}"]
        self.until(lambda: docker(*running) == "false")

    def until(self, true: Callable[[], bool]) -> None:
        for _ in range(300):
            if true():
                return
            time.sleep(0.1)
        self.fail("it did not happen")

    def model_said(self) -> str:
        return docker("logs", f"{self.outside}-model")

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

    def test_the_gate_passes_nothing_between_its_networks(self) -> None:
        with self.gate() as gate, gate.network("a"):
            forwards = docker(
                "exec", gate.container, "cat", "/proc/sys/net/ipv4/ip_forward"
            )

        self.assertEqual(forwards, "0")

    def test_a_key_that_is_not_taken_stops_before_any_run(self) -> None:
        docker("rm", "--force", f"{self.outside}-model")
        self.start_model(key_status=401)
        gate = self.gate()

        with self.assertRaisesRegex(RunnerError, "401"), gate:
            self.fail("the gate started")

        self.assertEqual(docker_gate.labelled("container", gate.label), [])

    def test_the_model_is_asked_through_the_gate_before_the_runs(self) -> None:
        with self.gate() as gate:
            preflight.ask_the_model(gate)
            asked = gate.ledger.total()

        docker("rm", "--force", f"{self.outside}-model")
        self.start_model(status=404)
        with (
            self.gate() as gate,
            self.assertRaisesRegex(RunnerError, "did not answer the check.*404"),
        ):
            preflight.ask_the_model(gate)

        self.assertGreater(asked, 0)

    def test_the_computer_a_killed_run_left_goes_with_its_project(self) -> None:
        gate = self.gate()
        network = f"{gate.name}-left"
        docker("network", "create", "--label", gate.label, network)
        project = f"com.docker.compose.project={self.outside}-left"
        sidecar = self.stays(
            f"{self.outside}-sidecar", "--label", project, "--network", network
        )
        # As a task's computer, which is on the network only through the sidecar.
        main = self.stays(
            f"{self.outside}-main",
            "--label",
            project,
            "--network",
            f"container:{sidecar}",
        )
        bystander = self.stays(f"{self.outside}-bystander", "--network", network)

        with gate:
            names = docker("ps", "--all", "--format", "{{.Names}}").split()

        self.assertNotIn(sidecar, names)
        self.assertNotIn(main, names)
        self.assertIn(bystander, names)

    def test_a_run_has_the_mirror_only_when_it_asks(self) -> None:
        target = json.dumps([["mirror", 8000]])
        gate = self.gate()
        gate.mirror = f"{self.outside}-model"
        with gate:
            with gate.network("a", mirror=True) as network:
                asked = self.inside(network, PROBE, target)
            with gate.network("b") as network:
                not_asked = self.inside(network, PROBE, target)

        self.assertEqual(json.loads(asked), [["mirror", 8000]])
        self.assertEqual(json.loads(not_asked), [])


if __name__ == "__main__":
    unittest.main()
