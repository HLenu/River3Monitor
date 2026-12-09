"""V2 数据源与协议编解码测试：Protobuf、BLE 帧打包解包、心跳与 OpenAPI 签名。"""

import base64
import unittest
from ecoflow.sources.ble import (
    build_enc_packet,
    build_packet,
    crc8,
    crc16,
    ecdh_type_size,
    parse_enc_packet,
    parse_packet,
)
from ecoflow.sources.openapi import EcoFlowClient
from ecoflow.sources.proto import RIVER3_SAMPLE_B64, RIVER3_SAMPLE_EXPECTED, decode_river3_payload


class TestSourcesAndProtocols(unittest.TestCase):
    def test_protobuf_decoding_test_vector(self):
        raw_bytes = base64.b64decode(RIVER3_SAMPLE_B64)
        parsed = decode_river3_payload(raw_bytes)
        self.assertIsInstance(parsed, dict)
        # 验证核心遥测字段与官方测试向量一致（浮点数容许单精度浮点误差，跳过非扁平字段）
        for k, expected_v in RIVER3_SAMPLE_EXPECTED.items():
            if expected_v is None:
                continue
            self.assertIn(k, parsed)
            if isinstance(expected_v, float):
                self.assertAlmostEqual(float(parsed[k]), float(expected_v), places=1)
            else:
                self.assertEqual(parsed[k], expected_v)

    def test_ble_framing_and_crc(self):
        data = b"\x01\x02\x03\x04"
        c8 = crc8(data)
        c16 = crc16(data)
        self.assertIsInstance(c8, int)
        self.assertIsInstance(c16, int)

        # 验证未加密帧打包与解析
        payload = b"hello-ecoflow"
        pkt = build_packet(0x20, 0x01, 0x02, 0x03, payload)
        parsed = parse_packet(pkt)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["payload"], payload)
        self.assertEqual(parsed["cmd_set"], 0x02)
        self.assertEqual(parsed["cmd_id"], 0x03)

        # 验证加密帧打包与解析
        enc_pkt = build_enc_packet(0x01, payload)
        parsed_enc = parse_enc_packet(enc_pkt)
        self.assertIsNotNone(parsed_enc)
        self.assertEqual(parsed_enc["payload"], payload)
        self.assertEqual(parsed_enc["frame_type"], 0x01)

        # 验证曲线长度对应关系
        self.assertEqual(ecdh_type_size(1), 52)
        self.assertEqual(ecdh_type_size(2), 56)
        self.assertEqual(ecdh_type_size(3), 64)

    def test_openapi_signature(self):
        client = EcoFlowClient(
            host="api.ecoflow.com",
            access_key="test-access-key",
            secret_key="test-secret-key",
        )
        params = {"sn": "TEST123456"}
        sign, params_str = client._sign(params, nonce="123456", timestamp="1700000000000")
        self.assertEqual(len(sign), 64)
        self.assertIn("sn=TEST123456", params_str)


    def test_river3_ble_field_decoding(self):
        from ecoflow.sources.ble import decode_protobuf_fields
        import struct

        # 构造 field 242 (float 59.0), field 4 (float 130.0), field 202 (varint 0), field 281 (varint 1)
        # tag 242: (242 << 3) | 5 = 1936 | 5 = 1941 -> varint: 0x95, 0x0F
        tag_242 = bytes([0x95, 0x0F]) + struct.pack("<f", 59.0)
        # tag 4: (4 << 3) | 5 = 37 (0x25)
        tag_4 = bytes([0x25]) + struct.pack("<f", 130.0)
        # tag 202: (202 << 3) | 0 = 1616 -> varint: 0xD0, 0x0C
        tag_202 = bytes([0xD0, 0x0C, 0x00])
        # tag 281: (281 << 3) | 0 = 2248 -> varint: 0xC8, 0x11
        tag_281 = bytes([0xC8, 0x11, 0x01])

        payload = tag_242 + tag_4 + tag_202 + tag_281
        decoded = decode_protobuf_fields(payload)
        self.assertAlmostEqual(decoded.get("bms_batt_soc", 0), 59.0, places=1)
        self.assertAlmostEqual(decoded.get("pow_out_sum_w", 0), 130.0, places=1)
        self.assertEqual(decoded.get("plug_in_info_ac_charger_flag"), 0)
        self.assertEqual(decoded.get("bms_chg_dsg_state"), 1)

    def test_ble_parse_packet_rejects_bad_crc(self):
        pkt = bytearray(build_packet(0x20, 0x01, 0x02, 0x03, b"crc-check"))
        self.assertIsNotNone(parse_packet(bytes(pkt)))
        bad_hdr = bytearray(pkt)
        bad_hdr[4] ^= 0x01
        self.assertIsNone(parse_packet(bytes(bad_hdr)))
        bad_tail = bytearray(pkt)
        bad_tail[-1] ^= 0x01
        self.assertIsNone(parse_packet(bytes(bad_tail)))

    def test_app_client_rejects_error_code_with_empty_message_and_redacts_bad_json(self):
        from unittest.mock import patch
        from ecoflow.sources.app_mqtt import EcoFlowAppClient

        class FakeResp:
            def __init__(self, body: bytes):
                self._body = body
            def __enter__(self):
                return self
            def __exit__(self, *a):
                return False
            def read(self):
                return self._body

        client = EcoFlowAppClient("api-cn.ecoflow.com", "u@test.invalid", "pw")
        with patch("urllib.request.urlopen", return_value=FakeResp(b'{"code":"8513","message":"","data":{}}')):
            with self.assertRaises(RuntimeError):
                client._request("POST", "/auth/login", b"{}", {}, retries=1)

        with patch("urllib.request.urlopen", return_value=FakeResp(b"SECRET_TOKEN_LEAK_12345")):
            with self.assertRaises(RuntimeError) as ctx:
                client._request("POST", "/auth/login", b"{}", {}, retries=1)
            self.assertNotIn("SECRET_TOKEN_LEAK_12345", str(ctx.exception))

    def test_ble_run_forever_prunes_consumed_inbox_frames(self):
        import asyncio
        import threading
        from unittest.mock import patch
        from ecoflow.sources import ble

        device = ble.River3Ble("AA:BB:CC:DD:EE:FF", "R651TEST", "uid1")

        class FakeBleakClient:
            def __init__(self, *_a, **_kw):
                pass
            async def connect(self):
                pass
            async def start_notify(self, _uuid, _cb):
                pass
            async def disconnect(self):
                pass

        stop = threading.Event()

        async def fake_handshake():
            for _ in range(100):
                device.inbox.append(("inner", b"\xaa\x03\x00\x00"))
            return True

        orig_sleep = asyncio.sleep

        async def stop_after_tick(_delay):
            stop.set()
            await orig_sleep(0)

        with patch("bleak.BleakClient", FakeBleakClient), \
             patch.object(device, "handshake", side_effect=fake_handshake), \
             patch.object(ble.asyncio, "sleep", side_effect=stop_after_tick):
            asyncio.run(device.run_forever(stop))

        self.assertEqual(len(device.inbox), 0)
        self.assertEqual(device.cursor, 0)


if __name__ == "__main__":
    unittest.main()
