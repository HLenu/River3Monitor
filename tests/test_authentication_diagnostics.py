import io
import json
import sys
import unittest
import urllib.error
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_ble as ble
import ecoflow_monitor as monitor


class AuthenticationDiagnosticsTests(unittest.IsolatedAsyncioTestCase):
    async def handshake(self, key_info=b"srand-private!!!" + b"!!" + b"xy", response_type=b"\x02", auth_frame=b"auth"):
        logger = Mock()
        device = ble.River3Ble("TEST", "TEST", "private-user-id", log_fn=logger)
        public = bytes.fromhex("a7" * 64)
        secret = bytes.fromhex("b8" * 32)
        session = bytes.fromhex("c9" * 16)
        frames = [ble.build_enc_packet(ble.FRAME_TYPE_COMMAND, b"\x01\x00\x01" + public),
                  ble.build_enc_packet(ble.FRAME_TYPE_COMMAND, response_type + b"private-ciphertext"),
                  b"status", auth_frame]
        with patch.object(ble, "generate_keypair", return_value=(123, public)), \
             patch.object(ble, "shared_secret", return_value=secret), \
             patch.object(ble, "ecdh_type_size", return_value=64), \
             patch.object(ble, "decrypt_aes_cbc", return_value=key_info), \
             patch.object(ble, "load_keydata", return_value=b"dummy"), \
             patch.object(ble, "generate_session_key", return_value=session), \
             patch.object(device, "_write", new_callable=AsyncMock), \
             patch.object(device, "_send_encrypted", new_callable=AsyncMock) as send, \
             patch.object(device, "_wait_enc_frame", new_callable=AsyncMock, side_effect=frames), \
             patch.object(device, "_decrypt_inner", side_effect=[{"payload": b"\x00"}, {"payload": b"\x00"}]), \
             patch.object(device, "send_time_sync", new_callable=AsyncMock), \
             patch.object(ble.asyncio, "sleep", new_callable=AsyncMock):
            await device._handshake()
        logs = "\n".join(call.args[0] for call in logger.call_args_list)
        for sensitive in (public.hex()[:24], secret.hex()[:32], session.hex(), key_info.hex(),
                          key_info[16:18].hex(), "private-user-id", ble.auth_payload(device.user_id, device.serial).decode()):
            if sensitive:
                self.assertNotIn(sensitive, logs)
        return device, logs, send

    async def test_success_keeps_authentication_packet_and_stage_results(self):
        device, logs, send = await self.handshake()
        self.assertEqual(device.auth_result, 0)
        self.assertIn("ECDH 完成", logs)
        self.assertIn("会话密钥已生成", logs)
        self.assertIn("认证结果 0x00", logs)
        auth = ble.parse_packet(send.await_args_list[1].args[0])
        self.assertEqual(auth["payload"], ble.auth_payload(device.user_id, device.serial))
        self.assertEqual(auth["cmd_id"], 0x86)

    async def test_short_session_data_reports_length_without_material(self):
        _, logs, send = await self.handshake(key_info=b"short-secret")
        self.assertIn("会话密钥数据过短：12 字节", logs)
        send.assert_not_awaited()

    async def test_wrong_session_type_reports_only_type(self):
        _, logs, send = await self.handshake(response_type=b"\x03\xde\xad\xbe")
        self.assertIn("会话密钥响应类型异常：3", logs)
        self.assertNotIn("03deadbe", logs)
        send.assert_not_awaited()

    async def test_auth_timeout_still_identifies_failure_stage(self):
        _, logs, _ = await self.handshake(auth_frame=None)
        self.assertIn("认证无响应（超时）", logs)


class AppAuthenticationDiagnosticsTests(unittest.TestCase):
    def client(self):
        return monitor.EcoFlowAppClient("test.invalid", "dummy@example.invalid", "dummy-password")

    def response(self, value):
        resp = Mock()
        resp.read.return_value = value.encode()
        resp.__enter__ = Mock(return_value=resp)
        resp.__exit__ = Mock(return_value=False)
        return resp

    def test_missing_login_field_does_not_expose_token(self):
        client = self.client()
        with patch.object(client, "_request", return_value={"data": {"token": "private-token"}}), \
             self.assertRaises(monitor.ApiError) as caught:
            client.login()
        self.assertNotIn("private-token", str(caught.exception))
        self.assertIn("登录响应缺少字段", str(caught.exception))

    def test_invalid_json_does_not_echo_authentication_response(self):
        with patch.object(monitor.urllib.request, "urlopen", return_value=self.response("private-token: not json")), \
             self.assertRaises(monitor.ApiError) as caught:
            self.client().login()
        self.assertNotIn("private-token", str(caught.exception))
        self.assertIn("/auth/login", str(caught.exception))

    def test_http_error_retains_status_without_response_body(self):
        error = urllib.error.HTTPError("https://test.invalid/auth/login", 401, "denied", {}, io.BytesIO(b"private-token"))
        with patch.object(monitor.urllib.request, "urlopen", side_effect=error), \
             self.assertRaises(monitor.ApiError) as caught:
            self.client().login()
        self.assertEqual(caught.exception.http_status, 401)
        self.assertNotIn("private-token", str(caught.exception))
        error.close()

    def test_business_rejection_retains_code_without_echoed_credentials(self):
        data = json.dumps({"message": "denied private-token", "code": 401, "data": {"certificatePassword": "private-pass"}})
        with patch.object(monitor.urllib.request, "urlopen", return_value=self.response(data)), \
             self.assertRaises(monitor.ApiError) as caught:
            self.client().login()
        self.assertEqual(caught.exception.code, "401")
        self.assertNotIn("private-token", str(caught.exception))
        self.assertNotIn("private-pass", str(caught.exception))

    def test_success_keeps_credentials_available_to_client(self):
        data = json.dumps({"message": "success", "code": 0, "data": {"token": "private-token", "user": {"userId": "dummy-user"}}})
        client = self.client()
        with patch.object(monitor.urllib.request, "urlopen", return_value=self.response(data)):
            client.login()
        self.assertEqual(client.token, "private-token")
        self.assertEqual(client.user_id, "dummy-user")


if __name__ == "__main__":
    unittest.main()
