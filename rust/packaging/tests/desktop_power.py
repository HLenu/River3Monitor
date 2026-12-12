"""Exercise the Power page in a private Windows profile (pywin32 and Pillow).

Run with --binary <river3-desktop.exe> --sha256 <digest> --example
<config.example.toml> --output <screenshots>. No daemon or installed profile
is needed. The only edits are in-memory changes to the low-battery list.
"""
import argparse
import ctypes
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import time
from itertools import groupby
from pathlib import Path

from PIL import Image
import win32con as wc
import win32gui as gui
import win32process
import win32ui

USER = ctypes.windll.user32
USER.PrintWindow.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint]
USER.GetDpiForWindow.argtypes = [ctypes.c_void_p]
THEMES = {
    "dark": ((8, 9, 11), (17, 19, 23)),
    "light": ((242, 244, 247), (255, 255, 255)),
}


def windows_for(pid):
    found = {}

    def visit(hwnd, _):
        if win32process.GetWindowThreadProcessId(hwnd)[1] == pid:
            if gui.GetClassName(hwnd) == "tray_icon_app":
                found["tray"] = hwnd
            if gui.IsWindowVisible(hwnd) and gui.GetWindowText(hwnd).startswith("River3Monitor"):
                found["main"] = hwnd
        return True

    gui.EnumWindows(visit, None)
    return found


def capture(hwnd):
    width, height = gui.GetClientRect(hwnd)[2:]
    hdc = gui.GetWindowDC(hwnd)
    src = win32ui.CreateDCFromHandle(hdc)
    dc = src.CreateCompatibleDC()
    bitmap = win32ui.CreateBitmap()
    bitmap.CreateCompatibleBitmap(src, width, height)
    old = dc.SelectObject(bitmap)
    try:
        assert USER.PrintWindow(hwnd, dc.GetSafeHdc(), 3)
        return Image.frombytes("RGB", (width, height), bitmap.GetBitmapBits(True), "raw", "BGRX")
    finally:
        dc.SelectObject(old)
        gui.DeleteObject(bitmap.GetHandle())
        dc.DeleteDC()
        gui.ReleaseDC(hwnd, hdc)


def runs(start, end, present, minimum):
    result = []
    for yes, group in groupby(range(start, end), key=present):
        if yes:
            part = list(group)
            if len(part) >= minimum:
                result.append((part[0], part[-1] + 1))
    return result


def measure(img, dpi, theme, count, *, full=True):
    """Check both card outlines, the common gutter and every remove glyph."""
    canvas, surface = THEMES[theme]
    pixel = img.load()
    width, height = img.size

    def px(points):
        return round(points * dpi)

    def vertical(x):
        return runs(px(114), height - px(3), lambda y: pixel[x, y] != canvas, px(50))

    rows = vertical(px(28))
    assert len(rows) == 2, ("missing card row", rows)
    right = vertical(width - px(28))
    assert len(right) == 2 and all(abs(a - b) <= 1 for r, s in zip(rows, right)
                                   for a, b in zip(r, s)), ("unequal bottoms", rows, right)
    assert abs(rows[1][0] - rows[0][1] - px(12)) <= 2, rows
    if full:
        assert rows[-1][-1] < height - px(15), ("second row clipped", rows)
    columns = []
    for top, bottom in rows:
        y = top + px(22)
        spans = runs(px(3), width - px(3), lambda x: pixel[x, y] != canvas, px(80))
        assert len(spans) == 2, ("overlap or missing card", spans)
        (a, b), (c, d) = spans
        assert abs(a - px(16)) <= 1 and abs(width - d - a) <= 2, spans
        assert abs((b - a) - (d - c)) <= 2 and abs(c - b - px(12)) <= 2, spans
        assert all(pixel[width // 2, y] == canvas for y in range(top, bottom)), "gutter covered"
        columns.append(spans)
    assert columns[0] == columns[1], ("column drift", columns)
    left, edge = columns[0][0]
    chips = []
    y = rows[0][0] + px(116)
    while len(chips) < count:
        assert y < rows[0][1] - px(150), ("thresholds overflow", chips)
        row = runs(left + px(10), edge - px(10), lambda x: pixel[x, y] != surface, px(70))
        assert row and all(a >= left + px(16) - 1 and b <= edge - px(16) + 1
                           and px(81) - 1 <= b - a <= px(97) + 1 for a, b in row), row
        for a, b in row:
            x = b - px(15)
            # The cross has two contrasting strokes against the elevated fill.
            corner = pixel[x - px(7), y]
            assert any(abs(pixel[i, y][1] - corner[1]) > 55
                       for i in range(x - px(2), x + px(2) + 1)), ("missing ×", x, y)
            chips.append((x, y))
        y += px(42)
    assert len(chips) == count, chips
    if full and count == 5:
        # Quiet hours, both command fields, and both token fields share a
        # common input column relative to their respective card edges.
        offsets = []
        for row, col, offset in [(0, 0, 335), (0, 1, 291), (0, 1, 327),
                                 (1, 0, 183), (1, 1, 183)]:
            y = rows[row][0] + px(offset)
            a, b = columns[row][col]
            fields = runs(a + px(165), b - px(10), lambda x: pixel[x, y] != surface, px(90))
            assert len(fields) == 1, ("missing field", row, col, fields)
            offsets.append(fields[0][0] - a)
        assert max(offsets) - min(offsets) <= 2, ("field drift", offsets)
    return dict(rows=rows, columns=columns[0], remove=chips, pixels=img.size, scale=dpi)


def exercise(proc, hwnd, out, theme, stress):
    dpi = USER.GetDpiForWindow(hwnd) / 96
    assert 1 <= dpi <= 4
    prefix = theme + ("-stress" if stress else "-default")
    results = {}

    def click(x, y):
        assert windows_for(proc.pid).get("main") == hwnd
        point = x | (y << 16)
        for event, flags in [(wc.WM_MOUSEMOVE, 0), (wc.WM_LBUTTONDOWN, 1), (wc.WM_LBUTTONUP, 0)]:
            gui.PostMessage(hwnd, event, flags, point)
        time.sleep(0.5)

    def resize(w, h):
        # Keep the QA client above the physical bottom edge. DWM can return
        # black pixels for newly exposed areas below the monitor on resize.
        gui.SetWindowPos(hwnd, 0, 0, 0, round(w * dpi), round(h * dpi),
                         wc.SWP_NOZORDER | wc.SWP_NOACTIVATE)
        time.sleep(0.65)
        width, height = gui.GetClientRect(hwnd)[2:]
        assert abs(width / dpi - w) <= 1 and abs(height / dpi - h) <= 1
        return width

    def check(name, count, full=True):
        img = capture(hwnd)
        img.save(out / (prefix + "-" + name + ".png"))
        results[name] = measure(img, dpi, theme, count, full=full)
        return results[name]

    def edit_tiers(name, previous, expected, point):
        # A repeated synthetic click at exactly the same pixel can be
        # coalesced by the desktop. Retry only after two frames still show
        # the known previous state, never on a new or malformed layout.
        for attempt in range(3):
            click(point[0] + attempt, point[1])
            for frame in range(2):
                img = capture(hwnd)
                img.save(out / (prefix + "-" + name + ".png"))
                try:
                    measured = measure(img, dpi, theme, expected)
                    if expected == 5 and len(previous["remove"]) == 6:
                        assert measured["rows"] == first["rows"], "wrapped row still present"
                except AssertionError:
                    if frame == 0:
                        time.sleep(0.3)
                        continue
                    if attempt == 2:
                        raise
                    old = measure(img, dpi, theme, len(previous["remove"]))
                    assert old["rows"] == previous["rows"] and old["remove"] == previous["remove"]
                    print(name, "unchanged after click, retrying", flush=True)
                    break
                results[name] = dict(measured, attempts=attempt + 1)
                return measured
        raise AssertionError("No verified change to the tier list")

    height = 1060 if stress else 970
    width = resize(1000, height)
    for _ in range(5):
        click(round(width / 2 + 42.5 * dpi), round(24 * dpi))
        r, g, _ = capture(hwnd).getpixel((round(width / 2 + 14 * dpi), round(24 * dpi)))
        if g - r > 80:  # Active marker on the Power tab.
            break
    else:
        raise AssertionError("Could not open Power")
    total = 13 if stress else 5
    first = check("minimum-width", total)
    if not stress:
        assert len({y for x, y in first["remove"]}) == 1
        current = edit_tiers("removed", first, 4, first["remove"][-1])
        # Only interact inside the top left card. Never click Save or Drill.
        x = current["columns"][0][1] - round(124 * dpi)
        y = current["rows"][0][0] + round(76 * dpi)
        restored = edit_tiers("restored", current, 5, (x, y))
        wrapped = edit_tiers("six", restored, 6, (x, y))
        assert wrapped["remove"][-1][1] > wrapped["remove"][0][1]
        edit_tiers("back-to-five", wrapped, 5, wrapped["remove"][-1])
    resize(1240, height)
    check("wide", total)
    if not stress:
        resize(1000, 660)
        check("minimum-height", total, full=False)
        # Only post to our own HWND. Do not move the physical mouse or
        # dispatch wheel events to whichever application has focus.
        width, height = gui.GetClientRect(hwnd)[2:]
        x, y = width // 2, height // 2
        sx, sy = gui.ClientToScreen(hwnd, (x, y))
        for dy in range(1, 5):
            assert windows_for(proc.pid).get("main") == hwnd
            gui.PostMessage(hwnd, wc.WM_MOUSEMOVE, 0, x | ((y + dy) << 16))
            point = (sx & 0xffff) | (((sy + dy) & 0xffff) << 16)
            gui.PostMessage(hwnd, wc.WM_MOUSEWHEEL, (-120 * 24) << 16, point)
            time.sleep(0.1)
        time.sleep(0.8)
        img = capture(hwnd)
        img.save(out / (prefix + "-scrolled.png"))
        pixel = img.load()
        canvas = THEMES[theme][0]

        def bands(x):
            return runs(round(80 * dpi), height - 4, lambda y: pixel[x, y] != canvas, round(30 * dpi))

        rows = bands(round(28 * dpi))
        assert len(rows) == 2 and rows == bands(width - round(28 * dpi)), rows
        top, bottom = rows[1]
        a, b = first["rows"][1]
        assert abs((bottom - top) - (b - a)) <= 2, ("second row cropped", rows)
        columns = runs(4, width - 4, lambda x: pixel[x, top + round(22 * dpi)] != canvas,
                       round(80 * dpi))
        assert columns == first["columns"], ("scroll drift", columns)
        results["scrolled"] = dict(rows=rows, columns=columns, pixels=img.size, scale=dpi)
    return results


def run(args, theme, stress):
    example = args.example.read_text(encoding="utf-8")
    assert 'source = "auto"' in example and "auto_shutdown = false" in example
    tiers = [50, 30, 20, 10, 5]
    if stress:
        tiers = [100, 99.99, 90, 80, 70, 60, 50, 40, 30, 20, 10, 5, 1]
        example = example.replace("grace_seconds = 60", "grace_seconds = 10")
        example = example.replace("allowed_senders = []", 'allowed_senders = ["127.0.0.1"]')
    settings = example.replace('theme = "auto"', f'theme = "{theme}"')
    settings = settings.replace("[50, 30, 20, 10]", str(tiers))
    with tempfile.TemporaryDirectory(prefix="River3 Power ") as tmp:
        private = Path(tmp)
        exe = private / "river3-desktop.exe"
        shutil.copyfile(args.binary, exe)
        assert hashlib.sha256(exe.read_bytes()).hexdigest() == args.sha256.lower()
        config = private / "config.toml"
        config.write_text(settings, encoding="utf-8")
        before = config.read_bytes()
        env = dict(os.environ, APPDATA=tmp, LOCALAPPDATA=tmp)
        proc = subprocess.Popen([str(exe), "--config", str(config)], cwd=private,
                                env=env, stdin=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 15
            while proc.poll() is None and time.monotonic() < deadline:
                windows = windows_for(proc.pid)
                if "main" in windows and "tray" in windows:
                    break
                time.sleep(0.1)
            else:
                raise AssertionError("Missing desktop or tray")
            time.sleep(1.4)
            result = exercise(proc, windows["main"], args.output, theme, stress)
        finally:
            if proc.poll() is None:
                tray = windows_for(proc.pid).get("tray")
                if tray:
                    gui.PostMessage(tray, wc.WM_COMMAND, 1008, 0)
            assert proc.wait(timeout=10) == 0
        assert config.read_bytes() == before, "The test must not save changes"
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--example", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    if not __debug__ or args.binary.name != "river3-desktop.exe":
        raise ValueError("Use assertions and the normal desktop executable")
    args.output.mkdir(parents=True, exist_ok=True)
    USER.SetProcessDPIAware()
    report = {"desktop_sha256": args.sha256.lower()}
    for theme in THEMES:
        for stress in (False, True):
            name = theme + ("-stress" if stress else "-default")
            report[name] = run(args, theme, stress)
            print(name, "OK", flush=True)
    (args.output / "power-layout.json").write_text(json.dumps(report, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
