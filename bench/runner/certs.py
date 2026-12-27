"""Certificates of one runner, by which Adam's boxes know the gate and the door.

Made with the machine's `openssl`. The authority lives as long as the runner does, in a
folder of its own, and is trusted by nothing but the bodies that the runner starts.
"""

import ipaddress
import subprocess
from dataclasses import dataclass
from pathlib import Path

from runner import RunnerError

# Where the machine keeps the authorities that programs trust.
SYSTEM_BUNDLE = Path("/etc/ssl/certs/ca-certificates.crt")
DAYS = "7"


def openssl(*words: str) -> None:
    done = subprocess.run(
        ["openssl", *words], capture_output=True, text=True, check=False
    )
    if done.returncode != 0:
        raise RunnerError(f"openssl: {done.stderr.strip()}")


def alt_name(address: str) -> str:
    try:
        ipaddress.ip_address(address)
    except ValueError:
        return f"DNS:{address}"
    return f"IP:{address}"


def key_words(key: Path) -> list[str]:
    words = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1"]
    return [*words, "-nodes", "-keyout", str(key), "-days", DAYS]


@dataclass(frozen=True)
class Authority:
    folder: Path

    @property
    def certificate(self) -> Path:
        return self.folder / "ca.pem"

    @property
    def key(self) -> Path:
        return self.folder / "ca.key"

    @property
    def bundle(self) -> Path:
        """The machine's authorities and this one."""
        return self.folder / "bundle.pem"

    @classmethod
    def make(cls, folder: Path, system: Path = SYSTEM_BUNDLE) -> "Authority":
        authority = cls(folder)
        words = ["req", "-x509", *key_words(authority.key)]
        words += ["-out", str(authority.certificate), "-subj", "/CN=adam-bench"]
        words += ["-addext", "keyUsage=critical,keyCertSign,cRLSign"]
        openssl(*words)
        authority.bundle.write_bytes(
            system.read_bytes() + b"\n" + authority.certificate.read_bytes()
        )
        return authority

    def issue(self, address: str, certificate: Path, key: Path) -> None:
        """A certificate of a server that is reached at this address or name."""
        words = ["req", "-x509", *key_words(key), "-out", str(certificate)]
        words += ["-CA", str(self.certificate), "-CAkey", str(self.key)]
        words += ["-subj", "/CN=adam-bench-server"]
        for extension in (
            f"subjectAltName={alt_name(address)}",
            "basicConstraints=critical,CA:FALSE",
            "keyUsage=critical,digitalSignature",
            "extendedKeyUsage=serverAuth",
        ):
            words += ["-addext", extension]
        openssl(*words)
