from __future__ import annotations

import base64
import json
import re
import struct
from pathlib import Path
from typing import Any

FIELDMAP_FILE = "river3_fieldmap.json"

RIVER3_CMD_MAP = {
    (254, 21): "River3DisplayPropertyUpload",
    (254, 22): "River3RuntimePropertyUpload",
    (32, 2): "River3CMSHeartBeatReport",
}

RIVER3_BMS_HEARTBEAT = {
    (3, 1), (3, 2), (3, 30), (3, 50),
    (32, 1), (32, 3), (32, 50), (32, 51), (32, 52),
    (254, 24), (254, 25), (254, 26), (254, 27), (254, 28), (254, 29), (254, 30),
}

WIRE_VARINT = 0
WIRE_64BIT = 1
WIRE_LENGTH = 2
WIRE_32BIT = 5
VARINT_TYPES = {"int32", "int64", "uint32", "uint64", "bool", "enum", "sint32", "sint64"}


def load_fieldmap(base_dir: Path | None = None) -> dict[str, Any]:
    candidates: list[Path] = []
    if base_dir is not None:
        candidates.extend([base_dir / FIELDMAP_FILE, base_dir.parent / FIELDMAP_FILE])
    candidates.append(Path(__file__).resolve().parents[2] / FIELDMAP_FILE)
    try:
        from app import resources
        candidates.append(resources.resource(FIELDMAP_FILE))
    except Exception:
        pass

    for path in candidates:
        try:
            if path.exists():
                return json.loads(path.read_text(encoding="utf-8"))
        except Exception:
            continue
    return {}


class ProtoDecoder:
    """标准库 protobuf 解码器：根据字段表将二进制数据解码为字典。"""

    def __init__(self, fieldmap: dict[str, Any] | None = None):
        self.fieldmap = fieldmap if fieldmap is not None else load_fieldmap()
        self.by_num: dict[str, dict[int, dict[str, Any]]] = {}
        for msg_name, fields in self.fieldmap.items():
            index = {}
            for fname, spec in fields.items():
                item = dict(spec)
                item["name"] = fname
                index[int(spec["num"])] = item
            self.by_num[msg_name] = index

    @property
    def ready(self) -> bool:
        return bool(self.fieldmap)

    @staticmethod
    def _read_varint(buf: bytes, i: int) -> tuple[int, int]:
        result = 0
        shift = 0
        while True:
            if i >= len(buf):
                raise ValueError("varint 越界")
            byte = buf[i]
            i += 1
            result |= (byte & 0x7F) << shift
            if not byte & 0x80:
                return result, i
            shift += 7
            if shift > 70:
                raise ValueError("varint 过长")

    def decode(self, message_name: str, data: bytes) -> dict[str, Any]:
        return self._message(message_name, bytes(data))

    def _message(self, message_name: str, buf: bytes) -> dict[str, Any]:
        fields = self.by_num.get(message_name)
        out: dict[str, Any] = {}
        i = 0
        while i < len(buf):
            key, i = self._read_varint(buf, i)
            field_no = key >> 3
            wire = key & 7
            if wire == WIRE_VARINT:
                raw, i = self._read_varint(buf, i)
            elif wire == WIRE_64BIT:
                raw = buf[i : i + 8]
                i += 8
            elif wire == WIRE_LENGTH:
                size, i = self._read_varint(buf, i)
                raw = buf[i : i + size]
                i += size
            elif wire == WIRE_32BIT:
                raw = buf[i : i + 4]
                i += 4
            else:
                raise ValueError(f"不支持的 wire type {wire}")

            spec = (fields or {}).get(field_no)
            if spec is None:
                continue
            value = self._convert(spec, wire, raw)
            name = spec["name"]
            if spec.get("label") == "repeated":
                bucket = out.setdefault(name, [])
                if isinstance(value, list) and wire == WIRE_LENGTH and spec["type"] != "message":
                    bucket.extend(value)
                else:
                    bucket.append(value)
            else:
                out[name] = value
        return out

    def _convert(self, spec: dict[str, Any], wire: int, raw: Any) -> Any:
        ftype = spec["type"]
        if ftype == "message":
            sub = str(spec.get("msg", "")).split(".")[-1]
            if not sub or sub not in self.fieldmap:
                return raw
            return self._message(sub, raw)
        if ftype == "string":
            return raw.decode("utf-8", "replace")
        if ftype == "bytes":
            return raw
        if ftype == "double":
            return struct.unpack("<d", raw)[0]
        if ftype == "float":
            return struct.unpack("<f", raw)[0]
        if ftype == "fixed64":
            return struct.unpack("<Q", raw)[0]
        if ftype == "sfixed64":
            return struct.unpack("<q", raw)[0]
        if ftype == "fixed32":
            return struct.unpack("<I", raw)[0]
        if ftype == "sfixed32":
            return struct.unpack("<i", raw)[0]
        if ftype in ("sint32", "sint64"):
            value = raw if isinstance(raw, int) else 0
            return (value >> 1) ^ -(value & 1)
        if ftype == "bool":
            return bool(raw)
        if spec.get("label") == "repeated" and wire == WIRE_LENGTH and ftype in VARINT_TYPES:
            values = []
            j = 0
            while j < len(raw):
                v, j = self._read_varint(raw, j)
                values.append(self._fix_signed(ftype, v))
            return values
        value = raw if isinstance(raw, int) else 0
        return self._fix_signed(ftype, value)

    @staticmethod
    def _fix_signed(ftype: str, value: int) -> int:
        if ftype in ("int32", "int64") and value >= 1 << 63:
            return value - (1 << 64)
        if ftype == "int32" and value >= 1 << 31:
            return value - (1 << 32)
        return value


def flatten_dict(node: dict[str, Any], parent: str = "", sep: str = "_") -> dict[str, Any]:
    items: dict[str, Any] = {}
    for key, value in (node or {}).items():
        new_key = f"{parent}{sep}{key}" if parent else key
        if isinstance(value, dict):
            items.update(flatten_dict(value, new_key, sep=sep))
        else:
            items[new_key] = value
    return items


def _maybe_base64(data: bytes) -> bytes:
    try:
        text = data.decode("ascii")
    except UnicodeDecodeError:
        return data
    stripped = "".join(text.split())
    if len(stripped) < 8 or len(stripped) % 4:
        return data
    if not re.fullmatch(r"[A-Za-z0-9+/]+={0,2}", stripped):
        return data
    try:
        decoded = base64.b64decode(stripped, validate=True)
        return decoded if decoded else data
    except Exception:
        return data


def decode_river3_payload(decoder: Any, raw: bytes | None = None) -> dict[str, Any]:
    """将睿 3 的 MQTT 原始报文解码为扁平指标字典。"""
    if raw is None and isinstance(decoder, (bytes, bytearray)):
        raw = bytes(decoder)
        decoder = ProtoDecoder()
    if not getattr(decoder, "ready", False) or not raw:
        return {}
    payload = _maybe_base64(raw)
    try:
        header_msg = decoder.decode("River3HeaderMessage", payload)
    except Exception:
        return {}
    merged: dict[str, Any] = {}
    for header in header_msg.get("header") or []:
        if not isinstance(header, dict):
            continue
        pdata = header.get("pdata") or b""
        if not pdata:
            continue
        src = int(header.get("src", 0) or 0)
        enc_type = int(header.get("enc_type", 0) or 0)
        seq = int(header.get("seq", 0) or 0)
        if enc_type == 1 and src != 32:
            pdata = bytes((byte ^ seq) & 0xFF for byte in pdata)
        cmd = (int(header.get("cmd_func", 0) or 0), int(header.get("cmd_id", 0) or 0))
        msg_name = RIVER3_CMD_MAP.get(cmd)
        if msg_name is None and cmd in RIVER3_BMS_HEARTBEAT:
            msg_name = "River3BMSHeartBeatReport"
        if msg_name is None:
            continue
        try:
            merged.update(flatten_dict(decoder.decode(msg_name, pdata)))
        except Exception:
            continue
    return merged


RIVER3_SAMPLE_B64 = (
    "ClMKNx0AwJhDJQAAUkO1AwDAmEOYDAHQDAGVDwAAsELwD1e1EAAAsELwEGT4EAXIEQL4FgKFFwAATUMQIDAAQP4BSBVwAcoBDFI2NT"
    "VURVNUMDAwMQouChL/XpcWOhmnV2lp6WX/VTw8CBgQATABQP4BSBZwWsoBDFI2NTVURVNUMDAwMQ=="
)
RIVER3_SAMPLE_EXPECTED = {
    "bms_batt_soc": 88.0,
    "pow_get_ac_in": 305.5,
    "pow_in_sum_w": 305.5,
    "bms_chg_dsg_state": 2,
    "bms_dsg_rem_time": 87,
    "cms_max_chg_soc": 100,
    "plug_in_info_ac_charger_flag": 1,
    "flow_info_ac_out": 2,
    "plug_in_info_ac_in_vol": 224.3,
    "bms_batt_vol": 52.6,
    "device_sn": None,
}
