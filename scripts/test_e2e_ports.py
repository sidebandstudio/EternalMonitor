import errno
import socket
import unittest
from unittest.mock import MagicMock, patch

from e2e_ports import choose_ports


class TestScenarioPorts(unittest.TestCase):
    def test_udp_choice_can_be_busy_on_tcp(self):
        sockets = [MagicMock() for _ in range(4)]
        for handle in sockets:
            handle.__enter__.return_value = handle
        sockets[0].getsockname.return_value = ("0.0.0.0", 41001)
        sockets[1].bind.side_effect = OSError(errno.EADDRINUSE, "in use")
        sockets[2].getsockname.return_value = ("0.0.0.0", 41002)
        with patch("e2e_ports.socket.socket", side_effect=sockets):
            self.assertEqual(choose_ports([0]), [41002])
        sockets[3].bind.assert_called_once_with(("0.0.0.0", 41002))
        for handle in sockets:
            handle.__exit__.assert_called_once()

    def test_explicit_busy_port_is_never_substituted(self):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as busy:
            busy.bind(("0.0.0.0", 0))
            port = busy.getsockname()[1]
            with self.assertRaisesRegex(ValueError, f"port {port} is in use"):
                choose_ports([0, port])

    def test_automatic_choices_are_distinct(self):
        ports = choose_ports([0, 0])
        self.assertTrue(all(0 < port <= 65535 for port in ports))
        self.assertNotEqual(*ports)
