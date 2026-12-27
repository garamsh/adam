"""Tests of how a certificate names its server."""

import unittest

from runner.certs import alt_name


class AltNameTest(unittest.TestCase):
    def test_an_address_and_a_name_are_each_named_as_what_they_are(self) -> None:
        self.assertEqual(alt_name("10.0.0.2"), "IP:10.0.0.2")
        self.assertEqual(alt_name("door.test"), "DNS:door.test")


if __name__ == "__main__":
    unittest.main()
