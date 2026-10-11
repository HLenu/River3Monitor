import copy
import sys
import types
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_monitor as monitor


class CredentialRenewalTests(unittest.TestCase):
    def config(self):
        data = copy.deepcopy(monitor.DEFAULT_CONFIG)
        data["ecoflow"].update(source="app", device_sn="TEST", app_email="test@example.invalid", app_password="dummy")
        data["monitor"].update(log_file="", state_file="")
        return monitor.Config(data, Path(__file__).resolve().parents[1])

    def certification(self, **changes):
        cert = dict(url="new.invalid", port=8883, certificateAccount="new-user", certificatePassword="new-pass")
        cert.update(changes)
        return cert

    def refreshed_client(self, cert=None, user_id="u1", error=None):
        return types.SimpleNamespace(login=Mock(side_effect=error), certification=Mock(return_value=cert if cert is not None else self.certification()),
                                     user_id=user_id, user_name="test", token="dummy-token")

    def source(self):
        source = monitor.AppSource(self.config(), Mock(), "TEST", None)
        source.client = self.refreshed_client()
        source.mqtt = monitor.MqttClient("old.invalid", username="old-user", password="old-pass", log=Mock())
        source.mqtt._subscriptions = [(source.topic_property, 0), (source.topic_get_reply(), 0)]
        source.mqtt.client_id = "ANDROID_KEEP_u1"
        return source

    def test_connack_auth_codes_are_exposed_without_parsing_error_text(self):
        for code in (4, 5):
            with self.subTest(code=code):
                client = monitor.MqttClient("test.invalid", use_tls=False)
                sock = Mock()
                with patch.object(client, "_open_socket", return_value=sock), \
                     patch.object(client, "_read_packet", return_value=(monitor.MQTT_CONNACK, 0, bytes([0, code]))), \
                     self.assertRaises(monitor.MqttError) as error:
                    client.connect()
                self.assertEqual(error.exception.return_code, code)
                self.assertFalse(client.connected)
                sock.close.assert_called_once()

    def test_non_auth_errors_do_not_request_credential_renewal(self):
        for error in (monitor.MqttError("protocol", return_code=1), monitor.MqttError("unavailable", return_code=3),
                      monitor.MqttError("transport"), OSError("mock transport")):
            with self.subTest(error=str(error)):
                callback = Mock()
                client = monitor.MqttClient("test.invalid", on_auth_failure=callback, log=Mock())
                def stop(seconds):
                    client._stop.set()
                with patch.object(client, "connect", side_effect=error), \
                     patch.object(client._stop, "wait", side_effect=stop):
                    client._run()
                callback.assert_not_called()

    def test_auth_errors_request_renewal_before_existing_backoff(self):
        for code in (4, 5):
            with self.subTest(code=code):
                callback = Mock()
                client = monitor.MqttClient("test.invalid", on_auth_failure=callback, log=Mock())
                def stop(seconds):
                    callback.assert_called_once()
                    client._stop.set()
                with patch.object(client, "connect", side_effect=monitor.MqttError("denied", return_code=code)), \
                     patch.object(client._stop, "wait", side_effect=stop) as wait:
                    client._run()
                callback.assert_called_once()
                wait.assert_called_once_with(2)
                self.assertFalse(client._reader_running)

    def test_renewal_callback_failure_does_not_stop_reconnect_loop(self):
        callback = Mock(side_effect=monitor.ApiError("mock offline"))
        client = monitor.MqttClient("test.invalid", on_auth_failure=callback, log=Mock())
        def stop(seconds):
            client._stop.set()
        with patch.object(client, "connect", side_effect=monitor.MqttError("denied", return_code=5)), \
             patch.object(client._stop, "wait", side_effect=stop) as wait:
            client._run()
        callback.assert_called_once()
        wait.assert_called_once_with(2)
        self.assertTrue(any("凭证" in call.args[0] for call in client.log.call_args_list))

    def test_stop_during_connect_does_not_request_renewal(self):
        callback = Mock()
        client = monitor.MqttClient("test.invalid", on_auth_failure=callback)
        def denied():
            client._stop.set()
            raise monitor.MqttError("denied", return_code=5)
        with patch.object(client, "connect", side_effect=denied), patch.object(client._stop, "wait"):
            client._run()
        callback.assert_not_called()

    def test_successful_renewal_updates_only_connection_credentials(self):
        source = self.source()
        old_topics = list(source.mqtt._subscriptions)
        new = self.refreshed_client()
        with patch.object(monitor, "EcoFlowAppClient", return_value=new), patch.object(monitor.time, "monotonic", return_value=100):
            source._refresh_credentials()
        new.login.assert_called_once()
        new.certification.assert_called_once()
        self.assertIs(source.client, new)
        self.assertEqual((source.mqtt.host, source.mqtt.port, source.mqtt.username, source.mqtt.password),
                         ("new.invalid", 8883, "new-user", "new-pass"))
        self.assertTrue(source.mqtt.use_tls)
        self.assertEqual(source.mqtt._subscriptions, old_topics)
        self.assertEqual(source.mqtt.client_id, "ANDROID_KEEP_u1")
        self.assertEqual(source.decoded_count, 0)
        self.assertEqual(source._field_received_at, {})

    def test_renewal_failure_preserves_old_client_and_credentials(self):
        source = self.source()
        old = source.client
        new = self.refreshed_client(error=monitor.ApiError("mock login failure"))
        with patch.object(monitor, "EcoFlowAppClient", return_value=new), \
             patch.object(monitor.time, "monotonic", return_value=100), self.assertRaises(monitor.ApiError):
            source._refresh_credentials()
        self.assertIs(source.client, old)
        self.assertEqual((source.mqtt.host, source.mqtt.username, source.mqtt.password), ("old.invalid", "old-user", "old-pass"))

    def test_invalid_certification_preserves_old_credentials(self):
        for cert in ({}, self.certification(port="invalid"), self.certification(port=0),
                     self.certification(port=65536), self.certification(certificatePassword=None)):
            with self.subTest(cert=cert):
                source = self.source()
                old = source.client
                new = self.refreshed_client(cert)
                with patch.object(monitor, "EcoFlowAppClient", return_value=new), \
                     patch.object(monitor.time, "monotonic", return_value=100), self.assertRaises(monitor.ApiError):
                    source._refresh_credentials()
                self.assertIs(source.client, old)
                self.assertEqual(source.mqtt.password, "old-pass")

    def test_identity_change_is_rejected_without_changing_subscriptions(self):
        source = self.source()
        old = source.client
        topics = list(source.mqtt._subscriptions)
        new = self.refreshed_client(user_id="different-user")
        with patch.object(monitor, "EcoFlowAppClient", return_value=new), \
             patch.object(monitor.time, "monotonic", return_value=100), self.assertRaises(monitor.ApiError):
            source._refresh_credentials()
        new.certification.assert_not_called()
        self.assertIs(source.client, old)
        self.assertEqual(source.mqtt._subscriptions, topics)

    def test_repeated_auth_failures_are_throttled_for_sixty_seconds(self):
        source = self.source()
        new = self.refreshed_client()
        now = [100.0]
        with patch.object(monitor, "EcoFlowAppClient", return_value=new) as factory, \
             patch.object(monitor.time, "monotonic", side_effect=lambda: now[0]):
            source._refresh_credentials()
            for now[0] in (101, 130, 159.99):
                source._refresh_credentials()
            self.assertEqual(factory.call_count, 1)
            now[0] = 160
            source._refresh_credentials()
            self.assertEqual(factory.call_count, 2)

    def test_failed_renewal_is_also_throttled_then_can_recover(self):
        source = self.source()
        new = self.refreshed_client(error=[monitor.ApiError("mock offline"), None])
        now = [100.0]
        with patch.object(monitor, "EcoFlowAppClient", return_value=new), \
             patch.object(monitor.time, "monotonic", side_effect=lambda: now[0]):
            with self.assertRaises(monitor.ApiError):
                source._refresh_credentials()
            now[0] = 130
            source._refresh_credentials()
            self.assertEqual(new.login.call_count, 1)
            now[0] = 160
            source._refresh_credentials()
        self.assertIs(source.client, new)
        self.assertEqual(new.login.call_count, 2)

    def test_stopped_source_does_not_login(self):
        source = self.source()
        source.mqtt._stop.set()
        with patch.object(monitor, "EcoFlowAppClient") as factory:
            source._refresh_credentials()
        factory.assert_not_called()

    def test_stop_during_login_does_not_fetch_or_install_new_certification(self):
        source = self.source()
        old = source.client
        new = self.refreshed_client()
        new.login.side_effect = source.mqtt._stop.set
        with patch.object(monitor, "EcoFlowAppClient", return_value=new):
            source._refresh_credentials()
        new.certification.assert_not_called()
        self.assertIs(source.client, old)
        self.assertEqual(source.mqtt.password, "old-pass")

    def test_stop_during_certification_does_not_install_new_credentials(self):
        source = self.source()
        old = source.client
        new = self.refreshed_client()
        def stopped_certification():
            source.mqtt._stop.set()
            return self.certification()
        new.certification.side_effect = stopped_certification
        with patch.object(monitor, "EcoFlowAppClient", return_value=new):
            source._refresh_credentials()
        self.assertIs(source.client, old)
        self.assertEqual(source.mqtt.password, "old-pass")

    def test_renewal_is_used_by_next_connect_and_existing_subscriptions(self):
        source = self.source()
        client = source.mqtt
        client.on_auth_failure = source._refresh_credentials
        new = self.refreshed_client()
        old_socket, new_socket = Mock(), Mock()
        replies = iter([(monitor.MQTT_CONNACK, 0, b"\x00\x04"),
                        (monitor.MQTT_CONNACK, 0, b"\x00\x00"),
                        (monitor.MQTT_SUBACK, 0, b"\x00\x01\x00"),
                        (monitor.MQTT_SUBACK, 0, b"\x00\x02\x00")])
        def response(timeout):
            try:
                return next(replies)
            except StopIteration:
                client._stop.set()
                return monitor.MQTT_PINGRESP, 0, b""
        with patch.object(monitor, "EcoFlowAppClient", return_value=new), \
             patch.object(monitor.time, "monotonic", return_value=100), \
             patch.object(client, "_open_socket", side_effect=[old_socket, new_socket]), \
             patch.object(client, "_read_packet", side_effect=response), \
             patch.object(client._stop, "wait", return_value=False):
            client._run()
        new.login.assert_called_once()
        old_socket.close.assert_called_once()
        self.assertIn(b"new-user", new_socket.sendall.call_args_list[0].args[0])
        self.assertIn(b"new-pass", new_socket.sendall.call_args_list[0].args[0])
        self.assertEqual(new_socket.sendall.call_count, 3)
        self.assertTrue(client.connected)
        self.assertFalse(client._reader_running)
        client.stop()

    def test_initial_start_registers_renewal_on_existing_mqtt_client(self):
        source = monitor.AppSource(self.config(), Mock(), "TEST", None)
        app = self.refreshed_client()
        mqtt = Mock()
        with patch.object(monitor, "EcoFlowAppClient", return_value=app), \
             patch.object(monitor, "MqttClient", return_value=mqtt) as factory:
            source.start()
        self.assertEqual(factory.call_args.kwargs["on_auth_failure"], source._refresh_credentials)
        mqtt.subscribe.assert_any_call(source.topic_property, 0)
        mqtt.subscribe.assert_any_call(source.topic_get_reply(), 0)
        mqtt.start.assert_called_once()


if __name__ == "__main__":
    unittest.main()
