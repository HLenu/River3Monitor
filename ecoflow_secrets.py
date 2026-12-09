"""DPAPI 凭据保护外观（重定向到 ecoflow.storage.secrets）"""
import sys
from ecoflow.storage.secrets import (
    PREFIX,
    SECRET_PATHS,
    available,
    decrypt_config_dict,
    decrypt_string,
    encrypt_config_dict,
    encrypt_string,
    protect,
    self_test,
    unprotect,
)

__all__ = [
    "PREFIX",
    "SECRET_PATHS",
    "available",
    "protect",
    "unprotect",
    "encrypt_string",
    "decrypt_string",
    "encrypt_config_dict",
    "decrypt_config_dict",
    "self_test",
]

def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if not args or args == ["self-test"]:
        return self_test()
    if args[0] in ("encrypt-config", "--decrypt"):
        from ecoflow.cli import main as cli_main

        return cli_main(args if args[0] == "encrypt-config" else ["encrypt-config", *args])
    print("用法：ecoflow_secrets.py [self-test | encrypt-config [--decrypt]]", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
