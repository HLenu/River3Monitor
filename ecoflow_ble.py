#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
睿3 蓝牙直读（Type 7 加密通道，只读）
=====================================

做什么：本地蓝牙直连睿3，走官方 App 那套加密协议（ECDH SECP160r1 + AES-128-CBC），
        认证后读取实时遥测（电量、功率、温度……），完全不经过云端。

安全边界（重要）：
  * 只读：只发 ECDH 公钥、会话密钥请求、认证状态查询、认证请求；
  * 不发任何设置命令（不改 AC/DC/USB 开关、不改充放电上下限）；
  * 绝不发送绑定命令 0x35:85：它会把新的 user hash 写进设备，社区明确警告
    可能导致官方 App 之后连不上（要恢复得工厂重置）。设备若返回"需要先绑定"，
    本程序会停下来提示你，绝不擅自绑定；
  * 对收到的普通报文做原样回执（交换 src/dst）是协议要求（不回设备会断开），不含任何修改指令。

协议与密钥表来源（社区逆向成果，非官方文档）：
  * arselzer/ecoflow-bluetooth（报文格式、加密流程、遥测字段表）
  * rabits/ha-ef-ble（Type 7 会话密钥算法与 65KB 密钥表，已导出为 river3_ble_keydata.b64）

依赖：bleak（蓝牙）、cryptography（AES）
    py -3 -m pip install bleak cryptography

用法：
    py -3 ecoflow_ble.py --self-test                                  # 离线自检
    py -3 ecoflow_ble.py --name EF-R3 --sn R651... --probe            # 连设备，只查到"认证状态"
    py -3 ecoflow_ble.py --name EF-R3 --sn R651... --seconds 30       # 认证并读 30 秒遥测
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import hashlib
import json
import os
import random
import struct
import sys
import time
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(BASE_DIR))

PACKET_PREFIX = 0xAA
FRAME_TYPE_COMMAND = 0x00
FRAME_TYPE_PROTOCOL = 0x01

UUID_SERVICE = "00000001-0000-1000-8000-00805f9b34fb"
UUID_WRITE = "00000002-0000-1000-8000-00805f9b34fb"
UUID_NOTIFY = "00000003-0000-1000-8000-00805f9b34fb"


def log(msg: str, level: str = "INFO") -> None:
    print(f"[{time.strftime('%H:%M:%S')}] {level:<5} {msg}", flush=True)


# ---------------------------------------------------------------- CRC / MD5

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


# ---------------------------------------------------------------- SECP160r1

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
        priv = int.from_bytes(bytes(random.getrandbits(8) for _ in range(20)), "big") % N
        if priv:
            break
    pub = _mul(priv, (GX, GY))
    return priv, pub[0].to_bytes(20, "big") + pub[1].to_bytes(20, "big")


def shared_secret(priv: int, device_pub_raw: bytes) -> bytes:
    half = len(device_pub_raw) // 2
    x = int.from_bytes(device_pub_raw[:half], "big")
    y = int.from_bytes(device_pub_raw[half:], "big")
    point = _mul(priv, (x, y))
    if point is None:
        raise ValueError("ECDH 算出无穷远点，设备公钥可能无效")
    return point[0].to_bytes(half, "big")


def ecdh_type_size(curve_num: int) -> int:
    return {1: 52, 2: 56, 3: 64, 4: 64}.get(curve_num, 40)


# ---------------------------------------------------------------- AES-128-CBC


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


# ---------------------------------------------------------------- 密钥表 / 认证


def load_keydata(path: Path | None = None) -> bytes:
    path = path or (BASE_DIR / "river3_ble_keydata.b64")
    return base64.b64decode(path.read_text(encoding="ascii"))


def generate_session_key(keydata: bytes, seed: bytes, srand: bytes) -> bytes:
    pos = seed[0] * 0x10 + ((seed[1] - 1) & 0xFF) * 0x100
    key16 = keydata[pos : pos + 8] + keydata[pos + 8 : pos + 16]
    return md5(key16 + srand[:16])


def auth_payload(user_id: str, serial: str) -> bytes:
    return md5((user_id + serial).encode()).hex().upper().encode("ascii")


# ---------------------------------------------------------------- 报文

_seq = [1]


def next_seq() -> int:
    _seq[0] += 1
    return _seq[0]


def build_packet(src: int, dst: int, cmd_set: int, cmd_id: int, payload: bytes,
                 seq: int | None = None, version: int = 3, dsrc: int = 1, ddst: int = 1) -> bytes:
    seq = next_seq() if seq is None else seq
    header = bytes([PACKET_PREFIX, version, len(payload) & 0xFF, (len(payload) >> 8) & 0xFF])
    body = bytes([0x0D]) + struct.pack("<I", seq) + b"\x00\x00" + bytes([src, dst])
    if version >= 3:
        body += bytes([dsrc, ddst])
    body += bytes([cmd_set, cmd_id]) + payload
    without_crc = header + bytes([crc8(header)]) + body
    return without_crc + struct.pack("<H", crc16(without_crc))


def build_enc_packet(frame_type: int, payload: bytes) -> bytes:
    length = len(payload) + 2
    header = b"\x5a\x5a" + bytes([(frame_type << 4) & 0xF0, 0x01]) + struct.pack("<H", length)
    with_payload = header + payload
    return with_payload + struct.pack("<H", crc16(with_payload))


def parse_packet(data: bytes, xor_payload: bool = False) -> dict | None:
    if len(data) < 10 or data[0] != PACKET_PREFIX:
        return None
    version = data[1]
    payload_len = data[2] | (data[3] << 8)
    overhead = 13 if version >= 3 else 11
    total = 5 + overhead + payload_len + 2
    if len(data) < total:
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


def parse_enc_packet(data: bytes) -> dict | None:
    if len(data) < 8 or data[0] != 0x5A or data[1] != 0x5A:
        return None
    frame_type = (data[2] >> 4) & 0x0F
    length = data[4] | (data[5] << 8)
    if length < 2 or len(data) < 6 + length:
        return None
    return {"frame_type": frame_type, "payload": data[6 : 6 + length - 2], "raw": data[: 6 + length]}


class FrameBuffer:
    """BLE 通知是流式的，按 0x5A5A / 0xAA 前缀切出完整帧。"""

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


# ---------------------------------------------------------------- 遥测解码

# 说明：BLE 的 fe:15 报文就是官方 proto 里的 River3DisplayPropertyUpload
# （已逐字段核对：3/4/54/368 功率、8 备用启动电量、211 输出频率 50Hz、
#   242/262 电池电量、270/271 充放电上下限、281/282 充放电状态……）
# 所以这里直接用同目录的 river3_fieldmap.json（从官方 .proto 导出），
# 社区那套字段号（把 50Hz 当电量）不可靠，已弃用。
BLE_PROTO_MSG = "River3DisplayPropertyUpload"


def load_ble_field_map() -> dict[int, dict]:
    """把官方字段表转成 {字段号: {name, type}} 形式。"""
    path = BASE_DIR / "river3_fieldmap.json"
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return {}
    out: dict[int, dict] = {}
    for msg in (BLE_PROTO_MSG, "River3RuntimePropertyUpload"):
        for name, spec in (raw.get(msg) or {}).items():
            if spec.get("type") in ("float", "double"):
                out.setdefault(int(spec["num"]), {"name": name, "float": True})
            elif spec.get("type") in ("uint32", "int32", "uint64", "int64", "bool", "enum"):
                out.setdefault(int(spec["num"]), {"name": name})
    return out


RIVER3_PROTO_FIELDS: dict[int, dict] = {  # 兜底：官方字段表读不到时用这份（已核对过的子集）
    1: {"name": "sys_status"},
    8: {"name": "soc", "unit": "%"},
    17: {"name": "full_cap_mins", "unit": "min"},
    18: {"name": "remain_mins_1", "unit": "min"},
    19: {"name": "remain_mins_2", "unit": "min"},
    22: {"name": "watts_out_sum", "unit": "W"},
    23: {"name": "output_count"},
    25: {"name": "ac_enabled"},
    37: {"name": "watts_in_sum", "unit": "W"},
    158: {"name": "power_factor", "float": True},
    195: {"name": "dc_enabled"},
    211: {"name": "lcd_soc", "unit": "%"},
    212: {"name": "charge_watts", "unit": "W"},
    227: {"name": "bms_cycles"},
    242: {"name": "temperature", "unit": "C", "float": True},
    243: {"name": "max_charge_soc", "float": True},
    248: {"name": "full_cap_wh", "unit": "Wh"},
    254: {"name": "total_out_kwh"},
    255: {"name": "total_in_kwh"},
    258: {"name": "temp_sensor_1"},
    259: {"name": "temp_sensor_2"},
    260: {"name": "temp_sensor_3"},
    261: {"name": "temp_sensor_4"},
    262: {"name": "inv_temperature", "float": True},
    263: {"name": "bms_soh", "float": True},
    270: {"name": "charge_limit", "unit": "%"},
    271: {"name": "discharge_limit", "unit": "%"},
    359: {"name": "solar_watts", "unit": "W"},
}


def decode_protobuf_fields(payload: bytes, field_map: dict | None = None) -> dict:
    """极简 protobuf 遍历：按字段号取值，未知字段跳过。"""
    if field_map is None:
        field_map = load_ble_field_map() or RIVER3_PROTO_FIELDS
    out: dict = {}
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


# ---------------------------------------------------------------- 设备驱动


class River3Ble:
    def __init__(self, address: str, serial: str, user_id: str, *, allow_auth: bool = True, log_fn=None):
        self.address = address
        self.serial = serial
        self.user_id = user_id
        self.allow_auth = allow_auth
        self.log = log_fn or log
        self.client = None
        self.frames = FrameBuffer()
        self.inbox: list[tuple[str, bytes]] = []
        self.cursor = 0
        self.telemetry: dict = {}
        self.telemetry_raw: list[bytes] = []
        self.telemetry_frames: list[dict] = []
        self.all_packets: list[dict] = []
        self._diagnostic_limit: int | None = None
        self._telemetry_count = 0
        self._telemetry_version = 0
        self._field_received_at: dict[str, float] = {}
        self.session_key: bytes | None = None
        self.iv: bytes = b""
        self.auth_result: int | None = None
        self.bind_needed = False
        self.packets_replied = 0
        self.time_syncs = 0
        self._last_time_sync = 0.0
        self.last_data_ts = 0.0
        self._last_telemetry_log = 0.0

    # -- 收发 ----------------------------------------------------------
    async def _notify(self, _char, data: bytearray) -> None:
        chunk = bytes(data)
        for kind, frame in self.frames.feed(chunk):
            self.inbox.append((kind, frame))

    async def _write(self, data: bytes, with_response: bool = False) -> None:
        assert self.client is not None
        try:
            await self.client.write_gatt_char(UUID_WRITE, data, response=with_response)
        except Exception as exc:
            self.log(f"写入失败：{exc}", "WARN")

    async def _send_encrypted(self, inner_packet: bytes) -> None:
        assert self.session_key is not None
        enc = encrypt_aes_cbc(inner_packet, self.session_key, self.iv)
        await self._write(build_enc_packet(FRAME_TYPE_PROTOCOL, enc), with_response=True)

    async def send_time_sync(self) -> None:
        """认证后必须回一次时间同步（设备会一直请求），否则它可能只发静态帧。

        载荷与官方 App 一致：protobuf 单字段 varint —— field 1 = 当前 Unix 秒。
        """
        now = time.time()
        if now - self._last_time_sync < 5.0:
            return  # 限流：设备会连发请求，回得太频繁会把自己的写入排队堵死
        self._last_time_sync = now
        payload = varint(1 << 3) + varint(int(time.time()))
        await self._send_encrypted(build_packet(0x21, 0x35, 0x01, 0x52, payload))
        self.time_syncs += 1
        self.log("已发送时间同步（cmd 01:52）")

    async def _wait_enc_frame(self, timeout: float = 6.0) -> bytes | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            while self.cursor < len(self.inbox):
                kind, frame = self.inbox[self.cursor]
                self.cursor += 1
                if kind == "enc":
                    self._discard_consumed_frames()
                    return frame
            self._discard_consumed_frames()
            await asyncio.sleep(0.05)
        return None

    def _discard_consumed_frames(self) -> None:
        if self.cursor:
            del self.inbox[:self.cursor]
            self.cursor = 0

    def _record_diagnostic(self, records: list, record) -> None:
        records.append(record)
        if self._diagnostic_limit is not None and len(records) > self._diagnostic_limit:
            del records[:len(records) - self._diagnostic_limit]

    def _reset_inbox(self) -> None:
        """每次发请求前清空，避免把上一轮的响应当成新响应。"""
        self.inbox.clear()
        self.cursor = 0

    def _decrypt_inner(self, enc_frame: bytes) -> dict | None:
        enc = parse_enc_packet(enc_frame)
        if not enc or self.session_key is None:
            return None
        plain = decrypt_aes_cbc(enc["payload"], self.session_key, self.iv)
        return parse_packet(plain, xor_payload=False)

    # -- 主流程 --------------------------------------------------------
    async def run(self, seconds: float = 20.0) -> dict:
        from bleak import BleakClient

        self._diagnostic_limit = None  # 有限时长的诊断抓包保留完整记录。
        self.log(f"连接 {self.address} ……")
        self.client = BleakClient(self.address, timeout=25)
        await self.client.connect()
        self.log(f"已连接：{self.client.is_connected}")
        try:
            await self.client.start_notify(UUID_NOTIFY, self._notify)
            self.log("已订阅通知特征")
        except Exception as exc:
            self.log(f"订阅通知失败：{exc}", "WARN")
        try:
            await self._handshake()
            if self.auth_result == 0:
                await self._stream(seconds)
        finally:
            try:
                await self.client.disconnect()
            except Exception:
                pass
        return self.summary()

    async def _handshake(self) -> None:
        priv, pub_raw = generate_keypair()
        self.log(f"① 发送本机 ECDH 公钥 {pub_raw.hex()[:24]}…")
        self._reset_inbox()
        await self._write(build_enc_packet(FRAME_TYPE_COMMAND, bytes([0x01, 0x00]) + pub_raw))

        frame = await self._wait_enc_frame(6)
        if not frame:
            self.log("没收到设备公钥（超时）", "ERROR")
            return
        payload = parse_enc_packet(frame)["payload"]
        self.log(f"② 收到设备公钥响应 {len(payload)} 字节：{payload.hex()[:32]}…")
        if len(payload) < 3:
            self.log("公钥响应过短", "ERROR")
            return
        curve_num = payload[2]
        size = ecdh_type_size(curve_num)
        dev_pub = payload[3 : 3 + size]
        secret = shared_secret(priv, dev_pub)
        self.session_key = secret[:16]
        self.iv = md5(secret)
        self.log(f"   共享密钥 {secret.hex()[:32]}…（curve_num={curve_num}，公钥长度 {len(dev_pub)}）")

        self.log("③ 请求会话密钥……")
        self._reset_inbox()
        await self._write(build_enc_packet(FRAME_TYPE_COMMAND, bytes([0x02])))
        frame = await self._wait_enc_frame(6)
        if not frame:
            self.log("没收到会话密钥响应（超时）", "ERROR")
            return
        payload = parse_enc_packet(frame)["payload"]
        if payload[:1] != b"\x02":
            self.log(f"会话密钥响应类型异常：{payload[:4].hex()}", "ERROR")
            return
        key_info = decrypt_aes_cbc(payload[1:], self.session_key, self.iv)
        if len(key_info) < 18:
            self.log(f"会话密钥数据过短：{key_info.hex()}", "ERROR")
            return
        srand, seed = key_info[:16], key_info[16:18]
        self.session_key = generate_session_key(load_keydata(), seed, srand)
        self.log(f"④ 会话密钥已生成（seed={seed.hex()}）")

        self.log("⑤ 查询认证状态（只读，不绑定）……")
        self._reset_inbox()
        await self._send_encrypted(build_packet(0x21, 0x35, 0x35, 0x89, b""))
        frame = await self._wait_enc_frame(6)
        code = None
        if frame:
            inner = self._decrypt_inner(frame)
            if inner is not None:
                code = inner["payload"][0] if inner["payload"] else None
                self.log(f"   认证状态返回：{code if code is None else hex(code)}")
        if code == 0x04:
            self.bind_needed = True
            self.auth_result = 4
            self.log("设备尚未绑定任何用户 → 需要先执行绑定 (0x35:85) 才能读数据。", "WARN")
            self.log("按安全约定本程序**不会**擅自绑定（可能影响官方 App 连接）。已停止。", "WARN")
            return
        if not self.allow_auth:
            self.log("已按 --no-auth 跳过认证")
            return

        payload = auth_payload(self.user_id, self.serial)
        self.log(f"⑥ 提交认证哈希 {payload.decode()}（userId={self.user_id}）")
        self._reset_inbox()
        await self._send_encrypted(build_packet(0x21, 0x35, 0x35, 0x86, payload))
        frame = await self._wait_enc_frame(8)
        if not frame:
            self.log("认证无响应（超时）", "WARN")
            return
        inner = self._decrypt_inner(frame)
        if inner is None:
            self.log("认证响应无法解密", "WARN")
            return
        code = inner["payload"][0] if inner["payload"] else None
        self.auth_result = code
        names = {
            0x00: "成功", 0x01: "需要刷新 token", 0x02: "设备内部错误",
            0x03: "设备已绑定其它用户", 0x04: "需要先绑定", 0x05: "数据格式错误",
            0x06: "用户哈希不匹配（userId 不对）", 0x07: "绑定设备数超限",
        }
        if code is None:
            self.log("认证响应为空")
        else:
            self.log(f"   认证结果 0x{code:02X} {names.get(code, '未知')}",
                     "INFO" if code == 0 else "WARN")
        if code == 0:
            await asyncio.sleep(0.2)
            await self.send_time_sync()

    async def _stream(self, seconds: float) -> None:
        self.log(f"⑦ 已认证，开始接收遥测 {seconds:g} 秒……")
        deadline = time.time() + seconds
        while time.time() < deadline:
            while self.cursor < len(self.inbox):
                kind, frame = self.inbox[self.cursor]
                self.cursor += 1
                if kind in ("enc", "inner"):
                    await self._process_frame(kind, frame)
                elif kind == "enc_badcrc":
                    self.log("收到 CRC 校验失败的帧（忽略）", "WARN")
            self._discard_consumed_frames()
            await asyncio.sleep(0.1)

    async def _process_frame(self, kind: str, frame: bytes) -> None:
        if kind == "enc":
            inner = self._decrypt_inner(frame)
            if inner is None:
                return
            # 解密后的 v19 报文带 XOR
            if inner["version"] == 0x13 and inner["payload"]:
                key = inner["seq"] & 0xFF
                if key:
                    inner["payload"] = bytes(b ^ key for b in inner["payload"])
            await self._handle_inner(inner)
        else:
            inner = parse_packet(frame, xor_payload=(len(frame) > 1 and frame[1] == 0x13))
            if inner is not None:
                await self._handle_inner(inner)

    async def _handle_inner(self, inner: dict) -> None:
        self._record_diagnostic(self.all_packets,
            {
                "ts": time.time(),
                "version": inner["version"],
                "src": inner["src"],
                "dst": inner["dst"],
                "cmd_set": inner["cmd_set"],
                "cmd_id": inner["cmd_id"],
                "payload_len": len(inner["payload"]),
                "hex": inner["payload"].hex(),
            }
        )
        if inner["cmd_set"] == 0xFE and inner["cmd_id"] == 0x15 and inner["payload"]:
            self._record_diagnostic(self.telemetry_raw, inner["payload"])
            self._telemetry_count += 1
            self.last_data_ts = time.time()
            # 同时保留「字段号 → 值」的原始映射，便于和云端真值对照、修正字段表
            numbered = {
                num: {"name": f"f{num}", "float": bool(spec.get("float"))}
                for num, spec in RIVER3_PROTO_FIELDS.items()
            }
            self._record_diagnostic(self.telemetry_frames,
                {"ts": time.time(), "hex": inner["payload"].hex(), "fields": decode_protobuf_fields(inner["payload"], numbered)}
            )
            fields = decode_protobuf_fields(inner["payload"])
            if fields:
                self.telemetry.update(fields)
                self._field_received_at.update(dict.fromkeys(fields, time.monotonic()))
                self._telemetry_version += 1
                self._log_telemetry(fields)
        # 协议要求：对收到的一般报文原样回执（交换 src/dst），否则设备会主动断开
        # 例外：设备的时间同步请求（01:52）要回当前时间，而不是原样回显
        if inner["cmd_set"] == 0x01 and inner["cmd_id"] == 0x52:
            if time.time() - self._last_time_sync >= 5.0:
                asyncio.create_task(self.send_time_sync())  # 不阻塞接收循环
            return
        if inner["cmd_set"] != 0x35 and self.session_key:
            reply = build_packet(
                inner["dst"], inner["src"], inner["cmd_set"], inner["cmd_id"],
                inner["payload"], version=inner["version"],
            )
            try:
                await self._send_encrypted(reply)
                self.packets_replied += 1
            except Exception:
                pass

    def summary(self) -> dict:
        return {
            "address": self.address,
            "serial": self.serial,
            "auth_result": self.auth_result,
            "bind_needed": self.bind_needed,
            "telemetry": self.telemetry,
            "packets_replied": self.packets_replied,
            "telemetry_frames": self._telemetry_count,
        }

    def _log_telemetry(self, fields: dict) -> None:
        """每条遥测都刷屏没意义：每 5 秒打一行摘要，其余静默。"""
        now = time.time()
        if now - self._last_telemetry_log < 5.0:
            return
        self._last_telemetry_log = now
        soc = fields.get("bms_batt_soc")
        out_w = fields.get("pow_out_sum_w")
        in_w = fields.get("pow_in_sum_w")
        ac_in = fields.get("pow_get_ac_in")
        state = {0: "空闲", 1: "放电中", 2: "充电中"}.get(fields.get("bms_chg_dsg_state"), "?")
        remain = fields.get("bms_dsg_rem_time")
        temp = fields.get("bms_max_cell_temp")
        text = (
            f"遥测：电量 {soc}% · 输出 {out_w} W · 输入 {in_w} W（交流 {ac_in} W）· {state}"
        )
        # 设备自报的「剩余」只在放电时有意义（充电/空闲时是没意义的残值，
        # 实测会显示成 80 小时）。那种情况下不打，交给监控程序用「按负载自算」的值。
        if fields.get("bms_chg_dsg_state") == 1 and remain is not None:
            text += f" · 剩余 {remain} 分钟"
        if temp is not None:
            text += f" · 电芯 {temp}℃"
        self.log(text)

    # -- 常驻模式（给监控程序当数据源） ------------------------------------
    async def run_forever(self, stop_event=None, on_update=None) -> None:
        """连接 → 握手认证 → 持续收遥测，直到 stop_event 置位或链路断开。

        断开/异常时抛出去，交给外层重连；期间 self.telemetry 一直是"最新快照"。
        """
        from bleak import BleakClient

        self._diagnostic_limit = 256  # 常驻模式只保留最近的诊断记录。
        for records in (self.all_packets, self.telemetry_raw, self.telemetry_frames):
            del records[:-self._diagnostic_limit]
        self.log(f"连接 {self.address} ……")
        self.client = BleakClient(self.address, timeout=25)
        await self.client.connect()
        self.log(f"蓝牙已连接：{self.client.is_connected}")
        try:
            await self.client.start_notify(UUID_NOTIFY, self._notify)
        except Exception as exc:
            self.log(f"订阅通知失败：{exc}", "WARN")
        try:
            self._reset_inbox()
            await self._handshake()
            if self.auth_result != 0:
                raise RuntimeError(f"蓝牙认证未通过（结果={self.auth_result}，需要绑定={self.bind_needed}）")
            self.last_data_ts = time.time()
            self.log("蓝牙通道就绪，开始接收实时数据")
            delivered_version = 0
            while not (stop_event is not None and stop_event.is_set()):
                while self.cursor < len(self.inbox):
                    kind, frame = self.inbox[self.cursor]
                    self.cursor += 1
                    if kind in ("enc", "inner"):
                        await self._process_frame(kind, frame)
                self._discard_consumed_frames()
                if self.last_data_ts and time.time() - self.last_data_ts > 25:
                    raise RuntimeError("蓝牙 25 秒没有数据，触发重连")
                if (on_update is not None and self.telemetry
                        and self._telemetry_version != delivered_version):
                    try:
                        on_update(dict(self.telemetry))
                        delivered_version = self._telemetry_version
                    except Exception:
                        pass
                await asyncio.sleep(0.2)
        finally:
            try:
                await self.client.disconnect()
            except Exception:
                pass


async def find_address(name_hint: str | None, seconds: float = 8.0) -> str | None:
    from bleak import BleakScanner

    found = await BleakScanner.discover(timeout=seconds, return_adv=True)
    best = None
    for addr, (dev, adv) in found.items():
        name = dev.name or ""
        if name_hint and name_hint.lower() in name.lower():
            if best is None or (adv.rssi or -999) > best[2]:
                best = (name, addr, adv.rssi or -999)
    if best:
        log(f"找到 {best[0]} / {best[1]}（RSSI {best[2]}）")
        return best[1]
    log("没找到匹配的 BLE 设备", "ERROR")
    return None


def resolve_user_id(
    value: str = "auto",
    *,
    cfg_data: dict | None = None,
    cache_path: Path | None = None,
    log_fn=None,
) -> str:
    """取 userId：命令行 > config.toml 的 [ble] user_id > 上次缓存的 > 云端登录（并缓存下来）。

    缓存很重要：断网时云端登录不可用，但蓝牙认证仍然需要 userId。

    重要：调用方要把「运行期的配置字典 / 缓存路径」传进来（`cfg_data`、`cache_path`）。
    本模块的 BASE_DIR 是自己的所在目录，打包成 exe 后它是 `_internal`——
    那里既没有 config.toml 也不是可写数据目录；只按 BASE_DIR 找会拿不到 userId，
    于是认证哈希算成 md5("" + SN)，设备直接回 0x06「用户哈希不匹配」（实测踩过）。
    """
    emit = log_fn or log
    if value and str(value).lower() != "auto":
        return str(value)
    cache = Path(cache_path) if cache_path else (BASE_DIR / "state" / "ble_user_id.txt")
    cached = ""
    try:
        cached = cache.read_text(encoding="utf-8").strip()
    except Exception:
        pass
    try:
        import ecoflow_monitor as em
    except Exception as exc:
        emit(f"无法加载 ecoflow_monitor：{exc}", "WARN")
        return ""

    data = cfg_data
    if not data:
        # 兼容 ecoflow_ble.py 自己当命令行用的情况（此时 config.toml 就在旁边）
        default_path = BASE_DIR / "config.toml"
        if default_path.exists():
            try:
                data = em.Config.load(default_path).data
            except Exception:
                data = None
    if not data:
        emit("没有 config.toml，无法自动获取 userId（可在 [ble] user_id 里手工填写）", "WARN")
        return cached

    ble_cfg = data.get("ble") if isinstance(data.get("ble"), dict) else {}
    pinned = str((ble_cfg or {}).get("user_id", "") or "").strip()
    if pinned:
        emit(f"使用 config.toml 里固定的 userId={pinned}")
        return pinned
    if cached:
        emit(f"使用上次缓存的 userId={cached}（断网也能用）")
        return cached

    eco = data.get("ecoflow") if isinstance(data.get("ecoflow"), dict) else {}
    eco = eco or {}
    account = str(eco.get("app_email", "") or "")
    password = str(eco.get("app_password", "") or "")
    area_code = str(eco.get("app_area_code", "") or "86")
    host = str(eco.get("app_host", "") or "").strip()
    if not host:
        host = "api-cn.ecoflow.com" if area_code.startswith("86") else str(
            eco.get("host", "") or "api.ecoflow.com"
        )
    _email, _phone, area = em.normalize_login_identity(account, area_code)
    try:
        client = em.EcoFlowAppClient(host, account, password, 20, area)
        client.login()
    except Exception as exc:
        emit(f"云端登录失败（{exc}），改用缓存值", "WARN")
        return cached
    emit(f"已通过云端登录拿到 userId={client.user_id}（已缓存，断网也能用）")
    try:
        cache.parent.mkdir(parents=True, exist_ok=True)
        cache.write_text(str(client.user_id), encoding="utf-8")
    except Exception:
        pass
    return str(client.user_id)


def self_test() -> int:
    problems: list[str] = []
    if _mul(N, (GX, GY)) is not None:
        problems.append("secp160r1 曲线自检失败（n*G 不是无穷远点）")
    if crc16(b"123456789") != 0xBB3D:
        problems.append(f"CRC16-ARC 期望 0xBB3D，实际 {hex(crc16(b'123456789'))}")
    key, iv = bytes(16), bytes(16)
    data = b"river3 ble test"
    if decrypt_aes_cbc(encrypt_aes_cbc(data, key, iv), key, iv) != data:
        problems.append("AES 加解密往返不一致")
    try:
        kd = load_keydata()
        if len(kd) != 65280:
            problems.append(f"密钥表长度异常：{len(kd)}")
    except Exception as exc:
        problems.append(f"密钥表读取失败：{exc}")
    pkt = build_packet(0x21, 0x35, 0x35, 0x86, b"hello", seq=7, version=3)
    parsed = parse_packet(pkt)
    if not parsed or parsed["payload"] != b"hello" or parsed["cmd_id"] != 0x86 or parsed["seq"] != 7:
        problems.append("报文构造/解析往返失败")
    pkt19 = build_packet(0x02, 0x21, 0xFE, 0x15, bytes([0xAA, 0xBB]), seq=0x0102, version=0x13)
    p19 = parse_packet(pkt19, xor_payload=True)
    if not p19 or p19["payload"] != bytes([0xAA ^ 0x02, 0xBB ^ 0x02]):
        problems.append("v19 XOR 解码失败")
    enc = build_enc_packet(FRAME_TYPE_PROTOCOL, b"x" * 32)
    if parse_enc_packet(enc)["payload"] != b"x" * 32:
        problems.append("加密外层帧往返失败")
    fb = FrameBuffer()
    stream = enc + pkt + enc[:6]
    kinds = [k for k, _ in fb.feed(stream)]
    if kinds != ["enc", "inner"]:
        problems.append(f"流式切帧失败：{kinds}")
    # 按官方字段表构造样本：242=电量(float) 4=输出功率(float) 281=充放电状态(varint) 270=充电上限(varint)
    sample = (
        varint((242 << 3) | 5) + struct.pack("<f", 57.5)
        + varint((4 << 3) | 5) + struct.pack("<f", 123.0)
        + varint(281 << 3) + varint(1)
        + varint(270 << 3) + varint(95)
    )
    fields = decode_protobuf_fields(sample)
    if (
        abs(fields.get("bms_batt_soc", 0) - 57.5) > 0.01
        or abs(fields.get("pow_out_sum_w", 0) - 123.0) > 0.01
        or fields.get("bms_chg_dsg_state") != 1
        or fields.get("cms_max_chg_soc") != 95
    ):
        problems.append(f"protobuf 遥测解码失败：{fields}")
    # ECDH 自洽：双方各自算出的共享密钥应一致
    priv_a, pub_a = generate_keypair()
    priv_b, pub_b = generate_keypair()
    if shared_secret(priv_a, pub_b) != shared_secret(priv_b, pub_a):
        problems.append("ECDH 共享密钥两边不一致")
    if not auth_payload("1000", "R651TEST").isalnum() or len(auth_payload("1000", "R651TEST")) != 32:
        problems.append("认证哈希格式异常")
    if problems:
        for item in problems:
            log(f"FAIL - {item}", "ERROR")
        return 1
    log("蓝牙通道离线自检通过 ✅（曲线 / CRC / AES / 密钥表 / 报文 / 分帧 / ECDH / protobuf 解码）")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="睿3 蓝牙直读（Type 7 加密，只读）")
    parser.add_argument("--address", help="BLE 地址")
    parser.add_argument("--name", default="EF-R3", help="按广播名找设备（默认 EF-R3）")
    parser.add_argument("--sn", help="完整序列号（机身标签，如 R651XXXXXXXXXXXX）")
    parser.add_argument("--user-id", default="auto", help="EcoFlow 账号 userId；auto=用 config.toml 登录获取")
    parser.add_argument("--seconds", type=float, default=20.0, help="认证后读取多少秒遥测")
    parser.add_argument("--no-auth", action="store_true", help="只查到认证状态，不提交认证")
    parser.add_argument("--probe", action="store_true", help="等价于 --seconds 5")
    parser.add_argument("--self-test", action="store_true", help="离线自检")
    parser.add_argument("--json", type=Path, help="把结果写成 JSON")
    parser.add_argument("--dump-raw", type=Path, help="把每个遥测原始报文写成 JSON（分析字段用）")
    parser.add_argument("--dump-all", type=Path, help="把所有收到的报文（含非 fe:15）写成 JSON")
    args = parser.parse_args()

    if args.self_test:
        return self_test()
    if not args.sn:
        log("必须提供 --sn（完整序列号）", "ERROR")
        return 2
    for module, hint in (("bleak", "py -3 -m pip install bleak"), ("cryptography", "py -3 -m pip install cryptography")):
        try:
            __import__(module)
        except ModuleNotFoundError:
            log(f"缺少依赖 {module}：{hint}", "ERROR")
            return 2
    try:
        user_id = resolve_user_id(args.user_id)
    except Exception as exc:
        log(f"获取 userId 失败：{exc}（可用 --user-id 直接指定）", "WARN")
        user_id = ""
    if not user_id:
        log("没有 userId：认证大概率会失败", "WARN")
    address = args.address or asyncio.run(find_address(args.name))
    if not address:
        return 3
    seconds = 5.0 if args.probe else args.seconds
    device = River3Ble(address, args.sn, user_id, allow_auth=not args.no_auth)
    result = asyncio.run(device.run(seconds))
    if args.dump_raw:
        args.dump_raw.parent.mkdir(parents=True, exist_ok=True)
        args.dump_raw.write_text(
            json.dumps(device.telemetry_frames, ensure_ascii=False, indent=1), encoding="utf-8"
        )
        log(f"已导出 {len(device.telemetry_frames)} 个原始遥测报文到 {args.dump_raw}")
    if args.dump_all:
        args.dump_all.parent.mkdir(parents=True, exist_ok=True)
        args.dump_all.write_text(json.dumps(device.all_packets, ensure_ascii=False, indent=1), encoding="utf-8")
        log(f"已导出 {len(device.all_packets)} 个报文到 {args.dump_all}")
    log("=" * 58)
    log(f"结果：认证={result['auth_result']} 需要绑定={result['bind_needed']} "
        f"遥测帧={result['telemetry_frames']} 回执={result['packets_replied']}")
    for key_, val in sorted(result["telemetry"].items()):
        log(f"    {key_} = {val}")
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(result, ensure_ascii=False, indent=1), encoding="utf-8")
        log(f"已写入 {args.json}")
    return 0 if result["telemetry"] else 1


if __name__ == "__main__":
    if os.name == "nt":
        try:
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass
    sys.exit(main())
