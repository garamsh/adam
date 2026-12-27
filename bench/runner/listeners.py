"""What else a container could reach at the gate's address.

Harbor lets a task's container out to a host, not to one port of it, and the agent in
there may use sudo. So the runner refuses to begin while anything but the gate listens
for TCP where the containers reach the gate. It reads the kernel's table of sockets,
which also has those that listen on every address. It does not see a firewall.
"""

import ipaddress
import socket
import sys
from collections.abc import Collection, Sequence
from pathlib import Path

from runner import RunnerError

TABLES = (Path("/proc/net/tcp"), Path("/proc/net/tcp6"))
LISTEN = "0A"

Address = ipaddress.IPv4Address | ipaddress.IPv6Address


def address_of(words: str) -> Address:
    """An address as the table writes it: 32-bit words, each in the host's order."""
    packed = b"".join(
        int(words[at : at + 8], 16).to_bytes(4, sys.byteorder)
        for at in range(0, len(words), 8)
    )
    return ipaddress.ip_address(packed)


def reaches(bound: Address, address: Address) -> bool:
    """Whether a socket bound so takes what is sent to the address."""
    if isinstance(bound, ipaddress.IPv6Address) and bound.ipv4_mapped:
        bound = bound.ipv4_mapped
    if bound.is_unspecified:
        # "::" takes IPv4 too, unless told not to, which the table does not say.
        return bound.version == 6 or address.version == 4
    return bound == address


def listening(host: str, tables: Sequence[Path] = TABLES) -> set[int]:
    """The TCP ports of this machine that answer at the host."""
    wanted = {
        ipaddress.ip_address(found[4][0])
        for found in socket.getaddrinfo(host, None, type=socket.SOCK_STREAM)
    }
    ports = set()
    for table in tables:
        for line in table.read_text(encoding="ascii").splitlines()[1:]:
            fields = line.split()
            words, _, port = fields[1].partition(":")
            bound = address_of(words)
            if fields[3] == LISTEN and any(reaches(bound, one) for one in wanted):
                ports.add(int(port, 16))
    return ports


def refuse_others(host: str, gate: Collection[int]) -> None:
    """Refuses a host where something that is not the gate listens, or not ours."""
    for found in socket.getaddrinfo(host, None, type=socket.SOCK_STREAM):
        with socket.socket(found[0], socket.SOCK_STREAM) as probe:
            try:
                probe.bind((found[4][0], 0))
            except OSError as error:
                raise RunnerError(
                    f"{host} is not an address of this machine, so what listens there "
                    "cannot be checked"
                ) from error
    others = sorted(listening(host) - set(gate))
    if others:
        ports = ", ".join(map(str, others))
        raise RunnerError(
            f"a task's container could reach more than the gate at {host}: "
            f"something listens on port {ports}"
        )
