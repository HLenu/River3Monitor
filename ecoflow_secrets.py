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

if __name__ == "__main__":
    sys.exit(self_test())
