"""蓝牙直读外观（重定向到 ecoflow.sources.ble）"""
import sys

from ecoflow.sources.ble import (
    FRAME_TYPE_COMMAND,
    FRAME_TYPE_PROTOCOL,
    PACKET_PREFIX,
    River3Ble,
    UUID_NOTIFY,
    UUID_SERVICE,
    UUID_WRITE,
    auth_payload,
    build_enc_packet,
    build_packet,
    crc8,
    crc16,
    decode_protobuf_fields,
    decrypt_aes_cbc,
    ecdh_type_size,
    encrypt_aes_cbc,
    find_address,
    generate_keypair,
    generate_session_key,
    load_keydata,
    md5,
    parse_enc_packet,
    parse_packet,
    resolve_user_id,
    shared_secret,
    varint,
)

__all__ = [
    "River3Ble",
    "find_address",
    "resolve_user_id",
    "crc8",
    "crc16",
    "md5",
    "varint",
    "generate_keypair",
    "shared_secret",
    "encrypt_aes_cbc",
    "decrypt_aes_cbc",
    "load_keydata",
    "generate_session_key",
    "auth_payload",
    "build_packet",
    "build_enc_packet",
    "parse_packet",
    "parse_enc_packet",
    "decode_protobuf_fields",
    "PACKET_PREFIX",
    "FRAME_TYPE_COMMAND",
    "FRAME_TYPE_PROTOCOL",
    "UUID_SERVICE",
    "UUID_WRITE",
    "UUID_NOTIFY",
    "main",
]


def main(argv: list[str] | None = None) -> int:
    from ecoflow.cli import main as cli_main

    args = sys.argv[1:] if argv is None else argv
    if args[:1] == ["ble-read"]:
        args = args[1:]
    return cli_main(["ble-read", *args])


if __name__ == "__main__":
    sys.exit(main())
