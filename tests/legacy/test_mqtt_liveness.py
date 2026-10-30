import socket
import struct
import sys
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor


class MqttLivenessTests(unittest.TestCase):
    def client(self, keepalive=10):
        client = monitor.MqttClient("test.invalid", use_tls=False, keepalive=keepalive, on_message=Mock(), log=Mock())
        client._sock = Mock()
        client.connected = True
        return client

    def ack(self, packet_id=1, code=0, flags=0):
        return monitor.MQTT_SUBACK, flags, struct.pack(">HB", packet_id, code)

    def test_matching_successful_suback_completes_subscription(self):
        client = self.client()
        with patch.object(client, "_read_packet", return_value=self.ack()) as read:
            client.subscribe("test/property")
        read.assert_called_once()
        self.assertIn(("test/property", 0), client._subscriptions)
        self.assertTrue(client.connected)

    def test_wrong_identifier_is_ignored_until_matching_ack_arrives(self):
        client = self.client()
        with patch.object(client, "_read_packet", side_effect=[self.ack(2), self.ack(1)]) as read:
            client.subscribe("test/property")
        self.assertEqual(read.call_count, 2)
        self.assertTrue(client.connected)

    def test_failed_subscription_is_not_treated_as_success(self):
        client = self.client()
        sock = client._sock
        with patch.object(client, "_read_packet", return_value=self.ack(code=0x80)), self.assertRaises(monitor.MqttError):
            client.subscribe("test/property")
        self.assertFalse(client.connected)
        sock.close.assert_called_once()

    def test_malformed_suback_is_rejected(self):
        for packet in ((monitor.MQTT_SUBACK, 0, b""),
                       (monitor.MQTT_SUBACK, 0, b"\x00\x01"),
                       (monitor.MQTT_SUBACK, 0, b"\x00\x01\x00\x00"),
                       self.ack(flags=1), self.ack(code=3), self.ack(code=1)):
            with self.subTest(packet=packet):
                client = self.client()
                with patch.object(client, "_read_packet", return_value=packet), self.assertRaises(monitor.MqttError):
                    client.subscribe("test/property")
                self.assertFalse(client.connected)

    def test_server_may_grant_lower_supported_qos(self):
        for requested, granted in ((1, 0), (1, 1), (2, 0), (2, 1), (2, 2)):
            with self.subTest(requested=requested, granted=granted):
                client = self.client()
                with patch.object(client, "_read_packet", return_value=self.ack(code=granted)):
                    client.subscribe("test/property", requested)
                self.assertTrue(client.connected)

    def test_property_messages_before_suback_are_still_dispatched(self):
        client = self.client()
        message = (monitor.MQTT_PUBLISH, 0, monitor._mqtt_str("test/property") + b"payload")
        with patch.object(client, "_read_packet", side_effect=[message, self.ack()]):
            client.subscribe("test/property")
        client.on_message.assert_called_once_with("test/property", b"payload")
        self.assertEqual(client.messages_received, 1)

    def test_wrong_ack_cannot_extend_monotonic_subscription_deadline(self):
        client = self.client()
        now = [100.0]
        def wrong_ack(timeout):
            now[0] += 6
            return self.ack(2)
        with patch.object(monitor.time, "monotonic", side_effect=lambda: now[0]), \
             patch.object(monitor.time, "time", return_value=-10000), \
             patch.object(client, "_read_packet", side_effect=wrong_ack), self.assertRaises(monitor.MqttError):
            client.subscribe("test/property", timeout=10)
        self.assertFalse(client.connected)

    def test_background_subscriptions_still_use_single_reader(self):
        client = self.client()
        client._reader_running = True
        with patch.object(client, "_read_packet") as read:
            client.subscribe("test/property")
        read.assert_not_called()
        self.assertTrue(client._need_resub)

    def test_ping_records_one_outstanding_request(self):
        client = self.client()
        with patch.object(monitor.time, "monotonic", return_value=100):
            client.ping()
            client.ping()
        client._sock.sendall.assert_called_once_with(b"\xc0\x00")
        self.assertEqual(client._ping_sent_at, 100)

    def test_valid_ping_response_clears_outstanding_request(self):
        client = self.client()
        with patch.object(monitor.time, "monotonic", return_value=100):
            client.ping()
        client._dispatch(monitor.MQTT_PINGRESP, 0, b"")
        self.assertIsNone(client._ping_sent_at)

    def test_malformed_ping_response_does_not_confirm_liveness(self):
        for flags, body in ((1, b""), (0, b"x")):
            with self.subTest(flags=flags, body=body):
                client = self.client()
                with patch.object(monitor.time, "monotonic", return_value=100):
                    client.ping()
                with self.assertRaises(monitor.MqttError):
                    client._dispatch(monitor.MQTT_PINGRESP, flags, body)
                self.assertEqual(client._ping_sent_at, 100)

    def test_idle_client_sends_ping_before_deadline(self):
        client = self.client()
        client._last_tx = 100
        with patch.object(monitor.time, "monotonic", return_value=106.9):
            client._check_keepalive()
        client._sock.sendall.assert_not_called()
        with patch.object(monitor.time, "monotonic", return_value=107):
            client._check_keepalive()
        client._sock.sendall.assert_called_once_with(b"\xc0\x00")

    def test_ping_response_timeout_is_not_renewed_by_property_messages(self):
        client = self.client()
        with patch.object(monitor.time, "monotonic", return_value=100):
            client.ping()
        client._dispatch(monitor.MQTT_PUBLISH, 0, monitor._mqtt_str("test/property") + b"payload")
        with patch.object(monitor.time, "monotonic", return_value=105), self.assertRaises(monitor.MqttError):
            client._check_keepalive()
        client.on_message.assert_called_once()

    def test_keepalive_ignores_wall_clock_jumps(self):
        client = self.client()
        with patch.object(monitor.time, "monotonic", return_value=100):
            client.ping()
        with patch.object(monitor.time, "time", return_value=-10000), \
             patch.object(monitor.time, "monotonic", return_value=105), self.assertRaises(monitor.MqttError):
            client._check_keepalive()

    def test_successful_send_uses_monotonic_clock(self):
        client = self.client()
        with patch.object(monitor.time, "monotonic", return_value=100), \
             patch.object(monitor.time, "time", return_value=-10000):
            client.publish("test/property", b"test")
        self.assertEqual(client._last_tx, 100)

    def test_socket_close_clears_previous_ping(self):
        client = self.client()
        with patch.object(monitor.time, "monotonic", return_value=100):
            client.ping()
        client._close_socket()
        self.assertIsNone(client._ping_sent_at)
        self.assertFalse(client.connected)

    def test_reconnect_restores_subscriptions_and_new_ping_epoch(self):
        client = self.client()
        client._subscriptions = [("test/property", 0)]
        client._ping_sent_at = 1
        sock = Mock()
        with patch.object(client, "_open_socket", return_value=sock), \
             patch.object(client, "_read_packet", side_effect=[(monitor.MQTT_CONNACK, 0, b"\x00\x00"), self.ack()]), \
             patch.object(monitor.time, "monotonic", return_value=100):
            client.connect()
        self.assertTrue(client.connected)
        self.assertIsNone(client._ping_sent_at)
        self.assertEqual(client._last_tx, 100)
        self.assertEqual(sock.sendall.call_count, 2)

    def test_reconnect_failed_subscription_does_not_leave_connection_ready(self):
        client = self.client()
        client._subscriptions = [("test/property", 0)]
        sock = Mock()
        with patch.object(client, "_open_socket", return_value=sock), \
             patch.object(client, "_read_packet", side_effect=[(monitor.MQTT_CONNACK, 0, b"\x00\x00"), self.ack(code=0x80)]), \
             self.assertRaises(monitor.MqttError):
            client.connect()
        self.assertFalse(client.connected)
        sock.close.assert_called_once()

    def test_background_missing_ping_response_enters_existing_reconnect_path(self):
        for traffic in (False, True):
            with self.subTest(traffic=traffic):
                client = self.client()
                sock = client._sock
                now = [100.0]
                client._last_tx = 100
                def read(timeout):
                    now[0] += 2
                    if traffic:
                        return monitor.MQTT_PUBLISH, 0, monitor._mqtt_str("test/property") + b"payload"
                    raise socket.timeout("mock idle")
                def stop_after_failure(seconds):
                    client._stop.set()
                with patch.object(monitor.time, "monotonic", side_effect=lambda: now[0]), \
                     patch.object(client, "_read_packet", side_effect=read), \
                     patch.object(client._stop, "wait", side_effect=stop_after_failure) as wait:
                    client._run()
                self.assertFalse(client.connected)
                self.assertFalse(client._reader_running)
                sock.close.assert_called_once()
                sock.sendall.assert_called_once_with(b"\xc0\x00")
                wait.assert_called_once_with(2)
                self.assertTrue(any("PINGRESP" in call.args[0] for call in client.log.call_args_list))


if __name__ == "__main__":
    unittest.main()
