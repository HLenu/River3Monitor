"""从 EcoFlow 官方协议定义（ef_river3.proto 的生成物）里导出字段表。

用途：让监控脚本用纯标准库解码睿3 的 MQTT 报文，不需要运行期安装 protobuf。
来源：tolwi/hassio-ecoflow-cloud 仓库中的 ef_river3_pb2.py（由 protoc 生成）。
"""

import json
import sys
import urllib.request
from pathlib import Path

WORK = Path(__file__).resolve().parent
PB2 = WORK / "ef_river3_pb2.py"
OUT = WORK / "river3_fieldmap.json"
URL = (
    "https://raw.githubusercontent.com/tolwi/hassio-ecoflow-cloud/main/"
    "custom_components/ecoflow_cloud/devices/internal/proto/ef_river3_pb2.py"
)

if not PB2.exists():
    req = urllib.request.Request(URL, headers={"User-Agent": "Mozilla/5.0"})
    PB2.write_bytes(urllib.request.urlopen(req, timeout=40).read())
    print("已下载", PB2, PB2.stat().st_size)

sys.path.insert(0, str(WORK))
import ef_river3_pb2  # noqa: E402

from google.protobuf.descriptor import FieldDescriptor  # noqa: E402

TYPE_NAMES = {
    FieldDescriptor.TYPE_DOUBLE: "double",
    FieldDescriptor.TYPE_FLOAT: "float",
    FieldDescriptor.TYPE_INT64: "int64",
    FieldDescriptor.TYPE_UINT64: "uint64",
    FieldDescriptor.TYPE_INT32: "int32",
    FieldDescriptor.TYPE_FIXED64: "fixed64",
    FieldDescriptor.TYPE_FIXED32: "fixed32",
    FieldDescriptor.TYPE_BOOL: "bool",
    FieldDescriptor.TYPE_STRING: "string",
    FieldDescriptor.TYPE_GROUP: "group",
    FieldDescriptor.TYPE_MESSAGE: "message",
    FieldDescriptor.TYPE_BYTES: "bytes",
    FieldDescriptor.TYPE_UINT32: "uint32",
    FieldDescriptor.TYPE_ENUM: "enum",
    FieldDescriptor.TYPE_SFIXED32: "sfixed32",
    FieldDescriptor.TYPE_SFIXED64: "sfixed64",
    FieldDescriptor.TYPE_SINT32: "sint32",
    FieldDescriptor.TYPE_SINT64: "sint64",
}
LABELS = {
    FieldDescriptor.LABEL_OPTIONAL: "optional",
    FieldDescriptor.LABEL_REQUIRED: "required",
    FieldDescriptor.LABEL_REPEATED: "repeated",
}

fieldmap: dict[str, dict] = {}
for name, msg in ef_river3_pb2.DESCRIPTOR.message_types_by_name.items():
    fields = {}
    for f in msg.fields:
        entry = {
            "num": f.number,
            "type": TYPE_NAMES.get(f.type, str(f.type)),
            "label": LABELS.get(f.label, "optional"),
        }
        if f.type == FieldDescriptor.TYPE_MESSAGE:
            entry["msg"] = f.message_type.full_name
        if f.type == FieldDescriptor.TYPE_ENUM:
            entry["msg"] = f.enum_type.full_name
        if f.label == FieldDescriptor.LABEL_REPEATED and f.type == FieldDescriptor.TYPE_MESSAGE:
            entry["packed"] = False
        fields[f.name] = entry
    fieldmap[name] = fields

OUT.write_text(json.dumps(fieldmap, ensure_ascii=False, indent=1, sort_keys=True), encoding="utf-8")
print("导出消息类型数量：", len(fieldmap))
print("文件：", OUT, OUT.stat().st_size)
print("\n消息列表：")
for k, v in sorted(fieldmap.items()):
    print(f"  {k} ({len(v)} 字段)")

print("\n关注字段所在的消息：")
for target in [
    "bms_batt_soc",
    "pow_get_ac_in",
    "plug_in_info_ac_in_vol",
    "bms_chg_dsg_state",
    "bms_dsg_rem_time",
    "plug_in_info_ac_charger_flag",
    "cms_max_chg_soc",
    "flow_info_ac_out",
    "pow_out_sum_w",
    "pow_in_sum_w",
]:
    hits = [m for m, f in fieldmap.items() if target in f]
    print(f"  {target:32} -> {hits}")
