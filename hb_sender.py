#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
市电心跳发送端（放到「插在市电墙上」的设备上运行）
==================================================

这个脚本很小，可以拷到任何有 Python 的机器上（旧笔记本、树莓派、NAS、另一台电脑……），
前提是：**这台设备插在市电墙上，市电一断它就没电**。然后让它朝跑监控的那台电脑（在睿3 上）发心跳。

用法：
    py -3 hb_sender.py --host 192.168.1.100            # 一直发，每秒一个
    py -3 hb_sender.py --host 192.168.1.100 --port 9999 --interval 1
    py -3 hb_sender.py --test 192.168.1.100            # 只发 10 个包，测通路

只走局域网 UDP，不需要互联网，不需要账号。
"""

import argparse
import socket
import time


def main() -> int:
    parser = argparse.ArgumentParser(description="市电心跳发送端")
    parser.add_argument("--host", required=True, help="跑监控的电脑 IP（局域网地址）")
    parser.add_argument("--port", type=int, default=9999)
    parser.add_argument("--interval", type=float, default=1.0, help="发送间隔秒数")
    parser.add_argument("--token", default="", help="与接收端 heartbeat.token 一致的口令")
    parser.add_argument("--test", action="store_true", help="只发 10 个包后退出")
    args = parser.parse_args()

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    limit = 10 if args.test else 0
    sent = 0
    prefix = f"hb {args.token} " if args.token else "hb "
    print(f"开始向 {args.host}:{args.port} 每 {args.interval:g} 秒发一个心跳（Ctrl+C 停止）")
    try:
        while True:
            try:
                sock.sendto(f"{prefix}{time.time():.3f}".encode(), (args.host, args.port))
                sent += 1
                if sent % 30 == 0:
                    print(f"已发送 {sent} 个心跳")
            except Exception as exc:
                print(f"发送失败：{exc}")
            if limit and sent >= limit:
                break
            time.sleep(args.interval)
    except KeyboardInterrupt:
        pass
    finally:
        sock.close()
    print(f"结束，共发送 {sent} 个心跳。")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
