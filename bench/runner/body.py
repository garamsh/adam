"""Adam's body as the runner starts it on this machine, for one run.

Its home is a folder of its own, its environment holds nothing of the runner's, and its
boxes trust the runner's authority beside the machine's: the body runs where the
machine's bundle of authorities is another file, and, when it is given names, its table
of hosts too.
"""

import contextlib
import json
import os
import signal
import subprocess
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path

from runner.certs import SYSTEM_BUNDLE

NAME = "bot"
SYSTEM_HOSTS = Path("/etc/hosts")
# Of the runner's environment, what a body on a person's machine needs.
PASSED_ON = ("PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "LANG", "USER")
COMMAND_WITHIN = 60.0


def processes_below(root: int, proc: Path = Path("/proc")) -> set[int]:
    """Those that the process started, and those that they did."""
    parents: dict[int, int] = {}
    for stat in proc.glob("[0-9]*/stat"):
        with contextlib.suppress(OSError, ValueError, IndexError):
            # After the name, which may hold anything, come the state and the parent.
            fields = stat.read_text(errors="replace").rpartition(")")[2].split()
            parents[int(stat.parent.name)] = int(fields[1])
    found: set[int] = set()
    new = {root}
    while new:
        new = {child for child, parent in parents.items() if parent in new} - found
        found |= new
    return found


def kill_all(root: int) -> None:
    """SIGKILL to the process and to all it started, stopped first so none is new."""
    stopped: set[int] = set()
    while new := ({root} | processes_below(root)) - stopped:
        for process in new:
            with contextlib.suppress(ProcessLookupError, PermissionError):
                os.kill(process, signal.SIGSTOP)
        stopped |= new
    for process in stopped:
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.kill(process, signal.SIGKILL)


@dataclass
class Body:
    # A folder with bin/adam and libexec/adam/, as it is installed.
    install: Path
    home: Path
    # The machine's authorities and the runner's.
    bundle: Path
    # The keys and secrets the spec names, each a file.
    keys: Mapping[str, Path] = field(default_factory=dict)
    # Names that only this body knows, each with its address.
    names: Mapping[str, str] = field(default_factory=dict)
    process: subprocess.Popen[bytes] | None = None

    @property
    def environment(self) -> dict[str, str]:
        kept = {name: os.environ[name] for name in PASSED_ON if name in os.environ}
        state = str(self.home / "state")
        return kept | {"HOME": str(self.home), "XDG_STATE_HOME": state}

    @property
    def logs(self) -> Path:
        return self.home / "state" / "adam" / NAME / "logs"

    def words(self, *words: str) -> list[str]:
        return [str(self.install.resolve() / "bin" / "adam"), *words]

    def run_words(self, spec: Path) -> list[str]:
        words = ["bwrap", "--dev-bind", "/", "/"]
        words += ["--ro-bind", str(self.bundle), str(SYSTEM_BUNDLE.resolve())]
        if self.names:
            hosts = self.home / "hosts"
            words += ["--ro-bind", str(hosts), str(SYSTEM_HOSTS.resolve())]
        words += ["--"]
        words += self.words("run", str(spec))
        for name, file in self.keys.items():
            words += ["--key", f"{name}={file}"]
        return words

    def start(self, spec: Mapping[str, object]) -> None:
        file = self.home / "spec.yaml"
        # JSON is YAML too.
        file.write_text(json.dumps(spec), encoding="utf-8")
        if self.names:
            lines = [f"{address} {name}\n" for name, address in self.names.items()]
            known = SYSTEM_HOSTS.read_text(encoding="utf-8")
            (self.home / "hosts").write_text(known + "\n" + "".join(lines))
        with (self.home / "run.log").open("ab") as log:
            self.process = subprocess.Popen(
                self.run_words(file),
                env=self.environment,
                cwd=self.home,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
            )

    def running(self) -> bool:
        return self.process is not None and self.process.poll() is None

    def ask(
        self, *words: str, within: float = COMMAND_WITHIN
    ) -> subprocess.CompletedProcess[str]:
        """One command of the command line; a code of -1 when it gave no answer."""
        try:
            return subprocess.run(
                self.words(*words),
                env=self.environment,
                capture_output=True,
                text=True,
                timeout=within,
                check=False,
            )
        except subprocess.TimeoutExpired as late:
            said = late.stdout or ""
            out = said.decode(errors="replace") if isinstance(said, bytes) else said
            return subprocess.CompletedProcess(words, -1, out, "no answer in time")

    def status(self) -> list[str]:
        """The lines of `adam status`; none when the body does not answer."""
        done = self.ask("status", NAME)
        return done.stdout.splitlines() if done.returncode == 0 else []

    def say(self, text: str) -> subprocess.CompletedProcess[str]:
        return self.ask("say", NAME, "--", text)

    def events(self) -> str:
        """All that happened. The command follows the body, so it is cut off."""
        return self.ask("events", NAME, "--after", "0", within=5).stdout

    def kill(self) -> None:
        """Ends the body's own processes, all at once and with no word to them."""
        if self.process is None:
            return
        kill_all(self.process.pid)
        self.process.wait()
        self.process = None
