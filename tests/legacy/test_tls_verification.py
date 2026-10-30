import socket
import ssl
import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor


class TlsVerificationTests(unittest.TestCase):
    def test_default_context_verifies_certificate_and_hostname(self):
        context = monitor.MqttClient._tls_context(verify=True)
        self.assertEqual(context.verify_mode, ssl.CERT_REQUIRED)
        self.assertTrue(context.check_hostname)

    def test_explicit_insecure_context_remains_available(self):
        context = monitor.MqttClient._tls_context(verify=False)
        self.assertEqual(context.verify_mode, ssl.CERT_NONE)
        self.assertFalse(context.check_hostname)

    def test_verified_connection_wraps_once_with_expected_hostname(self):
        client = monitor.MqttClient("test.invalid")
        raw, wrapped = Mock(), Mock()
        context = Mock()
        context.wrap_socket.return_value = wrapped
        with patch.object(monitor.socket, "create_connection", return_value=raw) as connect, \
             patch.object(client, "_tls_context", return_value=context) as make_context:
            self.assertIs(client._open_socket(15), wrapped)
        connect.assert_called_once_with(("test.invalid", 1883), timeout=15)
        make_context.assert_called_once_with(verify=True)
        context.wrap_socket.assert_called_once_with(raw, server_hostname="test.invalid")
        raw.close.assert_not_called()

    def test_tls_failure_closes_socket_without_insecure_retry(self):
        for error in (ssl.SSLCertVerificationError("mock certificate failure"),
                      ssl.SSLError("mock handshake failure"), OSError("mock failure")):
            with self.subTest(error=type(error).__name__):
                client = monitor.MqttClient("test.invalid")
                raw = Mock()
                context = Mock()
                context.wrap_socket.side_effect = error
                with patch.object(monitor.socket, "create_connection", return_value=raw) as connect, \
                     patch.object(client, "_tls_context", return_value=context) as make_context, \
                     self.assertRaises(type(error)):
                    client._open_socket(15)
                connect.assert_called_once()
                make_context.assert_called_once_with(verify=True)
                raw.close.assert_called_once()

    def test_context_creation_failure_closes_raw_socket(self):
        client = monitor.MqttClient("test.invalid")
        raw = Mock()
        with patch.object(monitor.socket, "create_connection", return_value=raw), \
             patch.object(client, "_tls_context", side_effect=ssl.SSLError("mock context failure")), \
             self.assertRaises(ssl.SSLError):
            client._open_socket(15)
        raw.close.assert_called_once()

    def test_explicit_insecure_mode_does_not_change_to_implicit_retry(self):
        client = monitor.MqttClient("test.invalid", tls_insecure=True)
        raw = Mock()
        context = Mock()
        context.wrap_socket.side_effect = ssl.SSLError("mock handshake failure")
        with patch.object(monitor.socket, "create_connection", return_value=raw) as connect, \
             patch.object(client, "_tls_context", return_value=context) as make_context, \
             self.assertRaises(ssl.SSLError):
            client._open_socket(15)
        connect.assert_called_once()
        make_context.assert_called_once_with(verify=False)
        raw.close.assert_called_once()

    def test_non_tls_connection_keeps_existing_behavior(self):
        client = monitor.MqttClient("test.invalid", use_tls=False)
        raw = Mock()
        with patch.object(monitor.socket, "create_connection", return_value=raw), \
             patch.object(client, "_tls_context") as make_context:
            self.assertIs(client._open_socket(15), raw)
        make_context.assert_not_called()
        raw.setsockopt.assert_called_once_with(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        raw.close.assert_not_called()

    def test_cleanup_failure_does_not_hide_original_tls_error(self):
        client = monitor.MqttClient("test.invalid")
        raw = Mock()
        raw.close.side_effect = OSError("mock close failure")
        context = Mock()
        error = ssl.SSLCertVerificationError("mock certificate failure")
        context.wrap_socket.side_effect = error
        with patch.object(monitor.socket, "create_connection", return_value=raw), \
             patch.object(client, "_tls_context", return_value=context), \
             self.assertRaises(ssl.SSLCertVerificationError) as caught:
            client._open_socket(15)
        self.assertIs(caught.exception, error)


if __name__ == "__main__":
    unittest.main()
