import asyncio
import json
import struct
import sys
import threading
import types
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import ecoflow_ble as ble


class BleBufferTests(unittest.IsolatedAsyncioTestCase):
    def device(self):
        return ble.River3Ble("TEST", "TEST", "TEST", log_fn=Mock())

    def packet(self, value):
        payload = ble.varint((242 << 3) | 5) + struct.pack("<f", value)
        return ble.build_packet(0x02, 0x21, 0xFE, 0x15, payload, seq=7, version=3)

    async def run_continuous(self, device, batches, process=None):
        stop = threading.Event()
        pending = iter(batches)
        client = types.SimpleNamespace(is_connected=True, connect=AsyncMock(), start_notify=AsyncMock(), disconnect=AsyncMock())
        async def enqueue():
            try:
                batch = next(pending)
            except StopIteration:
                stop.set()
                return
            for packet in batch:
                await device._notify(None, bytearray(packet))
        async def handshake():
            device.auth_result = 0
            await enqueue()
        async def tick(_):
            await enqueue()
        module = types.SimpleNamespace(BleakClient=Mock(return_value=client))
        with patch.dict(sys.modules, {"bleak": module}), \
             patch.object(device, "_handshake", side_effect=handshake), \
             patch.object(ble.asyncio, "sleep", side_effect=tick):
            if process is None:
                await device.run_forever(stop)
            else:
                with patch.object(device, "_process_frame", side_effect=process):
                    await device.run_forever(stop)
        client.disconnect.assert_awaited_once()

    async def test_continuous_diagnostics_are_bounded_and_count_is_total(self):
        device = self.device()
        batches = [[self.packet(i % 101) for i in range(400)] for _ in range(3)]
        await self.run_continuous(device, batches)
        self.assertEqual(len(device.all_packets), 256)
        self.assertEqual(len(device.telemetry_raw), 256)
        self.assertEqual(len(device.telemetry_frames), 256)
        self.assertEqual(device.summary()["telemetry_frames"], 1200)
        self.assertEqual(device.telemetry["bms_batt_soc"], 399 % 101)
        self.assertEqual(device.inbox, [])
        self.assertEqual(device.cursor, 0)

    async def test_consumed_continuous_frames_do_not_accumulate(self):
        device = self.device()
        seen = []
        async def consume(kind, packet):
            seen.append((kind, packet))
        batches = [[self.packet(i) for i in range(100)] for _ in range(10)]
        await self.run_continuous(device, batches, consume)
        self.assertEqual([frame for _, frame in seen], [frame for batch in batches for frame in batch])
        self.assertEqual(device.inbox, [])

    async def test_arrivals_during_processing_keep_order(self):
        device = self.device()
        first, second, third = (self.packet(i) for i in (1, 2, 3))
        seen = []
        async def consume(kind, packet):
            seen.append(packet)
            if packet == first:
                await device._notify(None, bytearray(third))
        await self.run_continuous(device, [[first, second]], consume)
        self.assertEqual(seen, [first, second, third])
        self.assertEqual(device.inbox, [])

    async def test_handshake_consumption_preserves_unread_frames(self):
        device = self.device()
        enc = ble.build_enc_packet(ble.FRAME_TYPE_COMMAND, b"response")
        device.inbox = [("enc_badcrc", b"ignored"), ("enc", enc), ("inner", b"pending")]
        self.assertEqual(await device._wait_enc_frame(), enc)
        self.assertEqual(device.inbox, [("inner", b"pending")])
        self.assertEqual(device.cursor, 0)

    async def test_fragmented_notifications_preserve_framing(self):
        device = self.device()
        packet = self.packet(57.5)
        for part in (packet[:2], packet[2:9], packet[9:]):
            await device._notify(None, bytearray(part))
        self.assertEqual(device.inbox, [("inner", packet)])
        await device._process_frame(*device.inbox[0])
        self.assertEqual(device.telemetry["bms_batt_soc"], 57.5)

    async def test_diagnostic_capture_preserves_complete_export(self):
        device = self.device()
        for i in range(400):
            await device._process_frame("inner", self.packet(i % 101))
        self.assertEqual(len(device.all_packets), 400)
        self.assertEqual(len(device.telemetry_frames), 400)
        self.assertEqual(device.summary()["telemetry_frames"], 400)
        self.assertEqual(len(json.loads(json.dumps(device.all_packets))), 400)
        self.assertEqual(len(json.loads(json.dumps(device.telemetry_frames))), 400)

    async def test_timed_capture_removes_consumed_frames(self):
        device = self.device()
        packet = self.packet(42)
        device.inbox = [("inner", packet)]
        now = [0.0]
        async def tick(_):
            now[0] = 2.0
        with patch.object(ble.time, "time", side_effect=lambda: now[0]), \
             patch.object(ble.asyncio, "sleep", side_effect=tick):
            await device._stream(1)
        self.assertEqual(device.inbox, [])
        self.assertEqual(device.cursor, 0)
        self.assertEqual(device.summary()["telemetry_frames"], 1)

    async def test_protocol_acknowledgement_is_preserved(self):
        device = self.device()
        device.session_key = bytes(16)
        packet = self.packet(12)
        with patch.object(device, "_send_encrypted", new_callable=AsyncMock) as send:
            await device._process_frame("inner", packet)
        send.assert_awaited_once()
        reply = ble.parse_packet(send.call_args.args[0])
        self.assertEqual(reply["src"], 0x21)
        self.assertEqual(reply["dst"], 0x02)
        self.assertEqual(reply["payload"], ble.parse_packet(packet)["payload"])
        self.assertEqual(device.packets_replied, 1)


if __name__ == "__main__":
    unittest.main()
