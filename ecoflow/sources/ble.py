from __future__ import annotations

import asyncio
import base64
import hashlib
import json
import logging
import secrets
import struct
import threading
import time
from pathlib import Path
from typing import Any, Callable

from ecoflow.sources.base import BaseSource, TelemetrySample
from ecoflow.sources.proto import ProtoDecoder, decode_river3_payload

logger = logging.getLogger("ecoflow.sources.ble")

PACKET_PREFIX = 0xAA
FRAME_TYPE_COMMAND = 0x00
FRAME_TYPE_PROTOCOL = 0x01

UUID_SERVICE = "00000001-0000-1000-8000-00805f9b34fb"
UUID_WRITE = "00000002-0000-1000-8000-00805f9b34fb"
UUID_NOTIFY = "00000003-0000-1000-8000-00805f9b34fb"

# ---------------- CRC / Crypto / SECP160r1 ----------------

_CRC8_TABLE = []
for _i in range(256):
    _c = _i
    for _ in range(8):
        _c = ((_c << 1) ^ 0x07) & 0xFF if _c & 0x80 else (_c << 1) & 0xFF
    _CRC8_TABLE.append(_c)

_CRC16_TABLE = []
for _i in range(256):
    _c = _i
    for _ in range(8):
        _c = ((_c >> 1) ^ 0xA001) if _c & 1 else (_c >> 1)
    _CRC16_TABLE.append(_c)


def crc8(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc = _CRC8_TABLE[(crc ^ byte) & 0xFF]
    return crc


def crc16(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc = ((crc >> 8) ^ _CRC16_TABLE[(crc ^ byte) & 0xFF]) & 0xFFFF
    return crc


def md5(data: bytes) -> bytes:
    return hashlib.md5(data).digest()


def varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        out.append(byte | (0x80 if value else 0))
        if not value:
            return bytes(out)


# SECP160r1 曲线参数
P = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF7FFFFFFF
A = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF7FFFFFFC
B = 0x1C97BEFC54BD7A8B65ACF89F81D4D4ADC565FA45
N = 0x0100000000000000000001F4C8F927AED3CA752257
GX = 0x4A96B5688EF573284664698968C38BB913CBFC82
GY = 0x23A628553168947D59DCC912042351377AC5FB32


def _inv(a: int, m: int) -> int:
    return pow(a, m - 2, m)


def _add(p1, p2):
    if p1 is None:
        return p2
    if p2 is None:
        return p1
    x1, y1 = p1
    x2, y2 = p2
    if x1 == x2 and (y1 + y2) % P == 0:
        return None
    if p1 == p2:
        lam = (3 * x1 * x1 + A) * _inv(2 * y1, P) % P
    else:
        lam = (y2 - y1) * _inv(x2 - x1, P) % P
    x3 = (lam * lam - x1 - x2) % P
    y3 = (lam * (x1 - x3) - y1) % P
    return (x3, y3)


def _mul(k: int, point):
    result = None
    addend = point
    while k:
        if k & 1:
            result = _add(result, addend)
        addend = _add(addend, addend)
        k >>= 1
    return result


def generate_keypair() -> tuple[int, bytes]:
    while True:
        priv = int.from_bytes(secrets.token_bytes(20), "big") % N
        if priv:
            break
    pub = _mul(priv, (GX, GY))
    return priv, pub[0].to_bytes(20, "big") + pub[1].to_bytes(20, "big")


def ecdh_type_size(curve_num: int) -> int:
    return {1: 52, 2: 56, 3: 64, 4: 64}.get(curve_num, 40)


def shared_secret(priv: int, device_pub_raw: bytes) -> bytes:
    half = len(device_pub_raw) // 2
    x = int.from_bytes(device_pub_raw[:half], "big")
    y = int.from_bytes(device_pub_raw[half:], "big")
    point = _mul(priv, (x, y))
    if point is None:
        raise ValueError("ECDH 算出无穷远点，设备公钥可能无效")
    return point[0].to_bytes(half, "big")


def encrypt_aes_cbc(data: bytes, key: bytes, iv: bytes) -> bytes:
    from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

    pad = 16 - (len(data) % 16)
    data = data + bytes([pad]) * pad
    enc = Cipher(algorithms.AES(key), modes.CBC(iv)).encryptor()
    return enc.update(data) + enc.finalize()


def decrypt_aes_cbc(data: bytes, key: bytes, iv: bytes) -> bytes:
    from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

    aligned = len(data) - (len(data) % 16)
    if aligned == 0:
        return b""
    dec = Cipher(algorithms.AES(key), modes.CBC(iv)).decryptor()
    out = dec.update(data[:aligned]) + dec.finalize()
    if out and 0 < out[-1] <= 16 and out.endswith(bytes([out[-1]]) * out[-1]):
        out = out[: -out[-1]]
    return out


def load_keydata(path: Path | None = None) -> bytes:
    candidates: list[Path] = []
    if path is not None:
        candidates.append(path)
    try:
        from app import resources

        candidates.append(resources.resource("river3_ble_keydata.b64"))
    except Exception:
        pass
    candidates.append(Path(__file__).resolve().parents[2] / "river3_ble_keydata.b64")
    for candidate in candidates:
        if candidate.is_file():
            return base64.b64decode(candidate.read_text(encoding="ascii"))
    raise FileNotFoundError(f"找不到蓝牙密钥表 river3_ble_keydata.b64（已搜索: {candidates}）")


def generate_session_key(keydata: bytes, seed: bytes, srand: bytes) -> bytes:
    pos = seed[0] * 0x10 + ((seed[1] - 1) & 0xFF) * 0x100
    key16 = keydata[pos : pos + 8] + keydata[pos + 8 : pos + 16]
    return md5(key16 + srand[:16])


def auth_payload(user_id: str, serial: str) -> bytes:
    return md5((user_id + serial).encode()).hex().upper().encode("ascii")


def build_packet(src: int, dst: int, cmd_set: int, cmd_id: int, payload: bytes, seq: int = 1, version: int = 3) -> bytes:
    header = bytes([PACKET_PREFIX, version, len(payload) & 0xFF, (len(payload) >> 8) & 0xFF])
    body = bytes([0x0D]) + struct.pack("<I", seq) + b"\x00\x00" + bytes([src, dst])
    if version >= 3:
        body += bytes([1, 1])  # dsrc, ddst
    body += bytes([cmd_set, cmd_id]) + payload
    without_crc = header + bytes([crc8(header)]) + body
    return without_crc + struct.pack("<H", crc16(without_crc))


def build_enc_packet(frame_type: int, payload: bytes) -> bytes:
    length = len(payload) + 2
    header = b"\x5a\x5a" + bytes([(frame_type << 4) & 0xF0, 0x01]) + struct.pack("<H", length)
    with_payload = header + payload
    return with_payload + struct.pack("<H", crc16(with_payload))


def parse_packet(data: bytes, xor_payload: bool = False) -> dict[str, Any] | None:
    if len(data) < 10 or data[0] != PACKET_PREFIX:
        return None
    version = data[1]
    payload_len = data[2] | (data[3] << 8)
    overhead = 13 if version >= 3 else 11
    total = 5 + overhead + payload_len + 2
    if len(data) < total:
        return None
    if crc8(data[:4]) != data[4]:
        return None
    if crc16(data[: total - 2]) != int.from_bytes(data[total - 2 : total], "little"):
        return None
    body = 5
    seq = int.from_bytes(data[body + 1 : body + 5], "little")
    src, dst = data[body + 7], data[body + 8]
    if version >= 3:
        cmd_set, cmd_id = data[body + 11], data[body + 12]
        payload_start = body + 13
    else:
        cmd_set, cmd_id = data[body + 9], data[body + 10]
        payload_start = body + 11
    payload = data[payload_start : payload_start + payload_len]
    if xor_payload:
        key = seq & 0xFF
        if key:
            payload = bytes(b ^ key for b in payload)
    return {
        "version": version, "seq": seq, "src": src, "dst": dst,
        "cmd_set": cmd_set, "cmd_id": cmd_id, "payload": payload, "raw": data[:total],
    }


def parse_enc_packet(data: bytes) -> dict[str, Any] | None:
    if len(data) < 8 or data[0] != 0x5A or data[1] != 0x5A:
        return None
    frame_type = (data[2] >> 4) & 0x0F
    length = data[4] | (data[5] << 8)
    if length < 2 or len(data) < 6 + length:
        return None
    return {"frame_type": frame_type, "payload": data[6 : 6 + length - 2], "raw": data[: 6 + length]}


class FrameBuffer:
    def __init__(self):
        self.buf = b""

    def feed(self, data: bytes) -> list[tuple[str, bytes]]:
        self.buf += data
        frames: list[tuple[str, bytes]] = []
        while True:
            i_enc = self.buf.find(b"\x5a\x5a")
            i_inner = self.buf.find(bytes([PACKET_PREFIX]))
            candidates = [i for i in (i_enc, i_inner) if i >= 0]
            if not candidates:
                self.buf = b""
                break
            start = min(candidates)
            if start:
                self.buf = self.buf[start:]
            if self.buf[:2] == b"\x5a\x5a":
                if len(self.buf) < 6:
                    break
                length = self.buf[4] | (self.buf[5] << 8)
                total = 6 + length
                if len(self.buf) < total:
                    break
                frame = self.buf[:total]
                ok = crc16(frame[: total - 2]) == int.from_bytes(frame[total - 2 : total], "little")
                frames.append(("enc" if ok else "enc_badcrc", frame))
                self.buf = self.buf[total:]
            else:
                if len(self.buf) < 5:
                    break
                version = self.buf[1]
                payload_len = self.buf[2] | (self.buf[3] << 8)
                overhead = 13 if version >= 3 else 11
                total = 5 + overhead + payload_len + 2
                if len(self.buf) < total:
                    break
                frames.append(("inner", self.buf[:total]))
                self.buf = self.buf[total:]
        return frames


def decode_protobuf_fields(payload: bytes, field_map: dict[int, dict] | None = None) -> dict[str, Any]:
    if field_map is None:
        # River 3 官方字段号映射
        field_map = {
            1: {"name": "sys_status"},
            3: {"name": "pow_in_sum_w", "float": True},
            4: {"name": "pow_out_sum_w", "float": True},
            54: {"name": "pow_get_ac_in", "float": True},
            61: {"name": "plug_in_info_ac_in_flag"},
            202: {"name": "plug_in_info_ac_charger_flag"},
            242: {"name": "bms_batt_soc", "float": True},
            254: {"name": "bms_dsg_rem_time"},
            259: {"name": "bms_max_cell_temp"},
            270: {"name": "cms_max_chg_soc"},
            271: {"name": "cms_min_dsg_soc"},
            281: {"name": "bms_chg_dsg_state"},
        }
    out: dict[str, Any] = {}
    i, n = 0, len(payload)
    while i < n:
        tag = 0
        shift = 0
        while i < n:
            b = payload[i]
            i += 1
            tag |= (b & 0x7F) << shift
            shift += 7
            if not b & 0x80:
                break
        field_no = tag >> 3
        wire = tag & 7
        if wire == 0:
            val = 0
            shift = 0
            while i < n:
                b = payload[i]
                i += 1
                val |= (b & 0x7F) << shift
                shift += 7
                if not b & 0x80:
                    break
        elif wire == 1:
            val = payload[i : i + 8]
            i += 8
        elif wire == 2:
            ln = 0
            shift = 0
            while i < n:
                b = payload[i]
                i += 1
                ln |= (b & 0x7F) << shift
                shift += 7
                if not b & 0x80:
                    break
            val = payload[i : i + ln]
            i += ln
        elif wire == 5:
            val = payload[i : i + 4]
            i += 4
        else:
            break

        spec = field_map.get(field_no)
        if not spec:
            continue
        if spec.get("float") and wire == 5 and len(val) == 4:
            out[spec["name"]] = struct.unpack("<f", val)[0]
        elif wire == 0:
            out[spec["name"]] = val
    return out


class River3Ble:
    """Type 7 蓝牙驱动：ECDH 握手、会话密钥派生、只读认证与遥测流解析。"""

    def __init__(
        self,
        address: str,
        serial: str,
        user_id: str,
        allow_auth: bool = True,
        decoder: Any = None,
        log_fn: Any = None,
        on_connected: Callable[[], None] | None = None,
    ):
        self.address = address
        self.serial = serial
        self.user_id = user_id
        self.allow_auth = allow_auth
        self.decoder = decoder
        self._log = log_fn
        self._on_connected = on_connected
        self.client: Any = None
        self.frames = FrameBuffer()
        self.inbox: list[tuple[str, bytes]] = []
        self.cursor = 0
        self.telemetry: dict[str, Any] = {}
        self.session_key: bytes | None = None
        self.iv: bytes = b""
        self.auth_result: int | None = None
        self.bind_needed = False
        self.last_data_ts = 0.0
        self._telemetry_version = 0
        self._field_received_at: dict[str, float] = {}

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    async def _notify(self, _char: Any, data: bytearray) -> None:
        for kind, frame in self.frames.feed(bytes(data)):
            self.inbox.append((kind, frame))

    async def _write(self, data: bytes, with_response: bool = False) -> None:
        if self.client:
            await self.client.write_gatt_char(UUID_WRITE, data, response=with_response)

    async def _send_encrypted(self, inner_packet: bytes) -> None:
        if self.session_key:
            enc = encrypt_aes_cbc(inner_packet, self.session_key, self.iv)
            await self._write(build_enc_packet(FRAME_TYPE_PROTOCOL, enc), with_response=True)

    async def _wait_enc_frame(self, timeout: float = 6.0) -> bytes | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            while self.cursor < len(self.inbox):
                kind, frame = self.inbox[self.cursor]
                self.cursor += 1
                if kind == "enc":
                    return frame
            await asyncio.sleep(0.05)
        return None

    def _decrypt_inner(self, enc_frame: bytes) -> dict[str, Any] | None:
        enc = parse_enc_packet(enc_frame)
        if not enc or self.session_key is None:
            return None
        plain = decrypt_aes_cbc(enc["payload"], self.session_key, self.iv)
        return parse_packet(plain, xor_payload=False)

    async def handshake(self) -> bool:
        priv, pub_raw = generate_keypair()
        self.inbox.clear()
        self.cursor = 0
        await self._write(build_enc_packet(FRAME_TYPE_COMMAND, bytes([0x01, 0x00]) + pub_raw))

        frame = await self._wait_enc_frame(6.0)
        if not frame:
            return False
        enc_pub = parse_enc_packet(frame)
        if not enc_pub:
            return False
        payload = enc_pub["payload"]
        if len(payload) < 3:
            return False
        curve_num = payload[2]
        size = ecdh_type_size(curve_num)
        dev_pub = payload[3 : 3 + size]
        if size != 40 or len(dev_pub) != size:
            self.log(f"不支持或截断的 ECDH 公钥（curve={curve_num}, len={len(dev_pub)}）", "ERROR")
            return False
        secret = shared_secret(priv, dev_pub)
        self.session_key = secret[:16]
        self.iv = md5(secret)

        self.inbox.clear()
        self.cursor = 0
        await self._write(build_enc_packet(FRAME_TYPE_COMMAND, bytes([0x02])))
        frame = await self._wait_enc_frame(6.0)
        if not frame:
            return False
        enc_key = parse_enc_packet(frame)
        if not enc_key:
            return False
        payload = enc_key["payload"]
        if payload[:1] != b"\x02":
            return False
        key_info = decrypt_aes_cbc(payload[1:], self.session_key, self.iv)
        if len(key_info) < 18:
            self.log(f"会话密钥数据过短（{len(key_info)} 字节）", "ERROR")
            return False
        srand, seed = key_info[:16], key_info[16:18]
        self.session_key = generate_session_key(load_keydata(), seed, srand)

        # 认证
        self.inbox.clear()
        self.cursor = 0
        if not self.user_id or self.user_id == "auto":
            resolved = resolve_user_id("auto", log_fn=self.log)
            if resolved:
                self.user_id = resolved
        payload = auth_payload(self.user_id, self.serial)
        await self._send_encrypted(build_packet(0x21, 0x35, 0x35, 0x86, payload))
        frame = await self._wait_enc_frame(8.0)
        if not frame:
            return False
        inner = self._decrypt_inner(frame)
        if not inner:
            return False
        code = inner["payload"][0] if inner["payload"] else None
        self.auth_result = code
        if code == 0:
            sync_payload = varint(1 << 3) + varint(int(time.time()))
            await self._send_encrypted(build_packet(0x21, 0x35, 0x01, 0x52, sync_payload))
            return True
        return False

    async def run_forever(self, stop_event: threading.Event | None = None, on_update: Any = None) -> None:
        from bleak import BleakClient

        self.client = BleakClient(self.address, timeout=25)
        await self.client.connect()
        try:
            await self.client.start_notify(UUID_NOTIFY, self._notify)
            if not await self.handshake():
                raise RuntimeError(f"蓝牙认证未通过（auth_result={self.auth_result}）")

            if self._on_connected is not None:
                self._on_connected()
            self.last_data_ts = time.monotonic()
            delivered_version = 0
            while not (stop_event is not None and stop_event.is_set()):
                while self.cursor < len(self.inbox):
                    kind, frame = self.inbox[self.cursor]
                    self.cursor += 1
                    if kind == "enc":
                        inner = self._decrypt_inner(frame)
                        if inner:
                            payload = inner.get("payload", b"")
                            if inner.get("version") == 0x13 and payload:
                                k = inner["seq"] & 0xFF
                                if k:
                                    payload = bytes(b ^ k for b in payload)
                                inner["payload"] = payload
                            cset, cid = inner.get("cmd_set"), inner.get("cmd_id")
                            fields = None
                            if self.decoder and hasattr(self.decoder, "decode"):
                                from ecoflow.sources.proto import RIVER3_CMD_MAP
                                msg_name = RIVER3_CMD_MAP.get((cset, cid))
                                if msg_name and payload:
                                    try:
                                        fields = self.decoder.decode(msg_name, payload)
                                    except Exception:
                                        fields = None
                            if not fields and cset == 0xFE and cid == 0x15 and payload:
                                fields = decode_protobuf_fields(payload)
                            if fields:
                                self.telemetry.update(fields)
                                now = time.monotonic()
                                self._field_received_at.update(dict.fromkeys(fields, now))
                                self._telemetry_version += 1
                                self.last_data_ts = now

                if self.cursor:
                    if self.cursor >= len(self.inbox):
                        self.inbox.clear()
                    else:
                        del self.inbox[: self.cursor]
                    self.cursor = 0

                if self.last_data_ts and time.monotonic() - self.last_data_ts > 35:
                    raise RuntimeError("蓝牙 35 秒没有数据，触发重连")
                if on_update and self.telemetry and self._telemetry_version != delivered_version:
                    on_update(TelemetrySample(dict(self.telemetry), dict(self._field_received_at)))
                    delivered_version = self._telemetry_version
                await asyncio.sleep(0.2)
        finally:
            await self.client.disconnect()


class BleSource(BaseSource):
    """蓝牙直读通道数据源。"""

    def __init__(self, address: str, serial: str, user_id: str, decoder: Any = None, log_fn: Any = None):
        self.address = address
        self.serial = serial
        self.user_id = user_id
        self.decoder = decoder
        self._log = log_fn

        self.telemetry: dict[str, Any] = {}
        self._field_received_at: dict[str, float] = {}
        self._sample_sequence = 0
        self.lock = threading.Lock()
        self.stop_event = threading.Event()
        self.thread: threading.Thread | None = None
        self.state = "未启动"
        self.reconnects = 0

    @property
    def name(self) -> str:
        return "ble"

    @property
    def sequence_id(self) -> int:
        return self._sample_sequence

    def log(self, msg: str, level: str = "INFO") -> None:
        if self._log is not None:
            self._log(msg, level)
        else:
            lvl = getattr(logging, level.upper(), logging.INFO)
            logger.log(lvl, msg)

    def start(self) -> None:
        self.thread = threading.Thread(target=self._run, name="ble-loop", daemon=True)
        self.thread.start()

    def _run(self) -> None:
        backoff = 5
        while not self.stop_event.is_set():
            try:
                self.state = "连接中"
                uid = self.user_id
                if not uid or uid == "auto":
                    resolved = resolve_user_id("auto", log_fn=self.log)
                    if resolved:
                        uid = resolved
                        self.user_id = resolved
                def on_connected() -> None:
                    nonlocal backoff
                    self.state = "已连接"
                    backoff = 5

                device = River3Ble(
                    self.address, self.serial, uid or self.user_id,
                    decoder=self.decoder, log_fn=self.log, on_connected=on_connected,
                )

                def on_update(sample: TelemetrySample) -> None:
                    nonlocal backoff
                    with self.lock:
                        self.telemetry = sample.data
                        self._field_received_at = sample.received_at
                        self._sample_sequence += 1
                    self.state = "已连接"
                    backoff = 5

                asyncio.run(device.run_forever(self.stop_event, on_update))
                if self.stop_event.is_set():
                    break
            except Exception as exc:
                if self.stop_event.is_set():
                    break
                with self.lock:
                    self.telemetry.clear()
                    self._field_received_at.clear()
                    self.reconnects += 1
                self.state = f"重连中（{exc}）"
                if "not found" in str(exc).lower():
                    try:
                        new_addr = asyncio.run(find_address(name_hint="EF-R3", seconds=4.0))
                        if new_addr and new_addr != self.address:
                            self.log(f"蓝牙重新发现设备地址: {new_addr}")
                            self.address = new_addr
                    except Exception:
                        pass
                self.log(f"蓝牙通道异常：{exc}；{backoff} 秒后重连", "WARN")
                self.stop_event.wait(backoff)
                backoff = min(backoff * 2, 120)
        self.state = "已停止"

    def read_sample(self) -> TelemetrySample | None:
        with self.lock:
            if not self.telemetry:
                return None
            return TelemetrySample(dict(self.telemetry), dict(self._field_received_at), self.reconnects)

    def read(self, wait: float = 5.0) -> dict[str, Any] | None:
        sample = self.read_sample()
        return (sample.current(time.monotonic()) or None) if sample else None

    def stop(self) -> None:
        self.stop_event.set()
        if self.thread and self.thread.is_alive():
            self.thread.join(timeout=5.0)


async def find_address(name_hint: str | None = "EF-R3", seconds: float = 8.0) -> str | None:
    from bleak import BleakScanner

    found = await BleakScanner.discover(timeout=seconds, return_adv=True)
    best = None
    for addr, (dev, adv) in found.items():
        name = dev.name or ""
        if name_hint and name_hint.lower() in name.lower():
            if best is None or (adv.rssi or -999) > best[2]:
                best = (name, addr, adv.rssi or -999)
    return best[1] if best else None


def resolve_user_id(
    value: str = "auto",
    *,
    cfg_data: dict[str, Any] | None = None,
    cache_path: Path | None = None,
    log_fn: Any = None,
) -> str:
    if value and value != "auto":
        return value.strip()
    if cfg_data:
        configured = str((cfg_data.get("ble") or {}).get("user_id") or "").strip()
        if configured and configured != "auto":
            return configured
    if cache_path and cache_path.exists():
        try:
            cached = cache_path.read_text(encoding="utf-8").strip()
            if cached:
                return cached
        except Exception:
            pass
    # 尝试登录云端取
    if cfg_data:
        from ecoflow.sources.app_mqtt import EcoFlowAppClient

        ec = cfg_data.get("ecoflow") or {}
        email = str(ec.get("app_email") or "").strip()
        pw = str(ec.get("app_password") or "").strip()
        if email and pw:
            try:
                client = EcoFlowAppClient(
                    str(ec.get("app_host") or "api-cn.ecoflow.com"),
                    email,
                    pw,
                    area_code=str(ec.get("app_area_code") or "86"),
                )
                client.login()
                if client.user_id:
                    if cache_path:
                        try:
                            cache_path.parent.mkdir(parents=True, exist_ok=True)
                            cache_path.write_text(client.user_id, encoding="utf-8")
                        except Exception:
                            pass
                    return client.user_id
            except Exception:
                pass
    return ""
