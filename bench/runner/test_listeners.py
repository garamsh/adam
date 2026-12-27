import socket
import sys
import tempfile
import unittest
from pathlib import Path

from runner import RunnerError, listeners


def listener(address: str) -> socket.socket:
    found = socket.socket()
    found.bind((address, 0))
    found.listen()
    return found


def written(word: str) -> str:
    """Four bytes given in hex, as the kernel's table writes them on this machine."""
    return f"{int.from_bytes(bytes.fromhex(word), sys.byteorder):08X}"


class ListenersTest(unittest.TestCase):
    def test_another_listener_at_the_address_is_refused(self) -> None:
        with listener("127.0.0.1") as gate, listener("127.0.0.1") as other:
            port = other.getsockname()[1]

            with self.assertRaisesRegex(RunnerError, rf"\b{port}\b"):
                listeners.refuse_others("127.0.0.1", {gate.getsockname()[1]})

    def test_a_listener_on_every_address_counts(self) -> None:
        with listener("0.0.0.0") as every, listener("127.0.0.2") as elsewhere:
            found = listeners.listening("127.0.0.1")

            self.assertIn(every.getsockname()[1], found)
            self.assertNotIn(elsewhere.getsockname()[1], found)

    def test_the_gate_alone_is_let_be(self) -> None:
        row = "  0: {}:{:04X} 00000000:0000 {} x"
        here = written("7F000001")
        rows = ["head", row.format(here, 81, "0A"), row.format(here, 82, "01")]
        with tempfile.TemporaryDirectory() as folder:
            table = Path(folder) / "tcp"
            table.write_text("\n".join(rows) + "\n")

            found = listeners.listening("127.0.0.1", [table])

        self.assertEqual(found, {81})

    def test_an_address_of_another_machine_is_refused(self) -> None:
        with self.assertRaisesRegex(RunnerError, "not an address of this machine"):
            listeners.refuse_others("192.0.2.1", set())


if __name__ == "__main__":
    unittest.main()
