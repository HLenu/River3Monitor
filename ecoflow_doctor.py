"""一键体检外观（重定向到 ecoflow.doctor）"""
import sys
from ecoflow.cli import main as cli_main
from ecoflow.doctor import _task_running, _task_state, run_doctor

__all__ = ["run_doctor", "_task_state", "_task_running", "main"]


def main() -> None:
    sys.exit(cli_main(["doctor"] + sys.argv[1:]))


if __name__ == "__main__":
    main()
