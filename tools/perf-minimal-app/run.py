#!/usr/bin/env python3
"""Repeatable cold-process and size receipt for the known W3COS Hello fixture."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import queue
import statistics
import struct
import subprocess
import threading
import time
import zlib

FIRST_FRAME = b"[W3C OS] first frame presented"
# Hello TSX fixture palette from examples/hello-tsx/app.tsx:
# root background #0f0f1a, secondary button #1a1a2e, accent #e94560.
# (22, 33, 62) is #16213e from examples/hello/app.json, not this fixture.
EXPECTED_COLORS = {(15, 15, 26), (26, 26, 46), (233, 69, 96)}


def file_record(path):
    if path is None:
        return None
    with path.open("rb") as stream:
        return {"path": str(path), "bytes": path.stat().st_size,
                "sha256": hashlib.file_digest(stream, "sha256").hexdigest()}


def png_payload(path):
    """Decode the known runtime's non-interlaced, RGBA8 PNG for a smoke audit."""
    data = path.read_bytes()
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise ValueError("invalid PNG signature")
    if data[12:16] != b"IHDR" or len(data) < 33:
        raise ValueError("PNG lacks IHDR")
    w, h, bits, color, compression, filtering, interlace = struct.unpack(
        ">2I5B", data[16:29])
    if not (0 < w <= 8192 and 0 < h <= 8192 and w * h <= 8_388_608):
        raise ValueError("unexpected PNG dimensions")
    if (bits, color, compression, filtering, interlace) != (8, 6, 0, 0, 0):
        raise ValueError("expected runtime RGBA8 PNG")
    pos = 8
    chunks = []
    while pos + 12 <= len(data):
        length, kind = struct.unpack_from(">I4s", data, pos)
        begin, end = pos + 8, pos + 8 + length
        if end + 4 > len(data):
            raise ValueError("truncated PNG chunk")
        if kind == b"IDAT":
            chunks.append(data[begin:end])
        if kind == b"IEND":
            break
        pos = end + 4
    else:
        raise ValueError("PNG lacks IEND")
    pixels = zlib.decompress(b"".join(chunks))
    stride = w * 4
    if len(pixels) != h * (stride + 1):
        raise ValueError("bad PNG image data length")
    return w, h, pixels


def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    return a if pa <= pb and pa <= pc else b if pb <= pc else c


def audit_png(path):
    w, h, pixels = png_payload(path)
    stride = w * 4
    previous = bytearray(stride)
    colors = set()
    for y in range(h):
        begin = y * (stride + 1)
        kind = pixels[begin]
        if kind > 4:
            raise ValueError("unknown PNG filter")
        row = bytearray(pixels[begin + 1:begin + 1 + stride])
        for i in range(stride):
            a = row[i - 4] if i >= 4 else 0
            b = previous[i]
            c = previous[i - 4] if i >= 4 else 0
            if kind == 1:
                row[i] = (row[i] + a) & 255
            elif kind == 2:
                row[i] = (row[i] + b) & 255
            elif kind == 3:
                row[i] = (row[i] + ((a + b) // 2)) & 255
            elif kind == 4:
                row[i] = (row[i] + paeth(a, b, c)) & 255
        for i in range(0, stride, 4):
            rgb = tuple(row[i:i + 3])
            if rgb in EXPECTED_COLORS and row[i + 3] == 255:
                colors.add(rgb)
        if colors == EXPECTED_COLORS:
            return {"width": w, "height": h, "expected_colors_verified": True,
                    "artifact": file_record(path)}
        previous = row
    raise ValueError(f"first raster lacked Hello fixture colors: {EXPECTED_COLORS - colors}")


def rss_bytes(pid):
    if platform.system() == "Linux":
        try:
            lines = Path(f"/proc/{pid}/status").read_text().splitlines()
        except (FileNotFoundError, ProcessLookupError):
            return None
        for line in lines:
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) * 1024
        return None
    child = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)],
                           capture_output=True, text=True, check=False)
    value = child.stdout.strip()
    return int(value) * 1024 if child.returncode == 0 and value.isdecimal() else None


def launch_env(runtime):
    # Do not inherit toggles that alter the measured startup or backend.
    env = {k: v for k, v in os.environ.items() if not k.startswith("W3COS_")}
    env["W3COS_RENDERER"] = "cpu"
    env["W3COS_AOT_WINDOW"] = "1"
    if runtime is not None:
        env["W3COS_RUNTIME_LIB"] = str(runtime)
    return env


def measure(command, timeout, idle_delay, idle_window, sample_interval,
            dump=None, runtime=None):
    env = launch_env(runtime)
    if dump is not None:
        env["W3COS_FRAME_DUMP"] = str(dump)
    event = queue.Queue()
    samples = []
    stop = threading.Event()
    log_tail = []
    launch = time.perf_counter_ns()
    proc = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.PIPE, env=env)
    spawn_return = time.perf_counter_ns()

    def listen():
        seen = False
        for line in proc.stderr:
            stamp = time.perf_counter_ns()
            line = line.strip()
            log_tail.append(line.decode("utf-8", errors="replace"))
            del log_tail[:-12]
            if line == FIRST_FRAME and not seen:
                seen = True
                event.put(stamp)
        if not seen:
            event.put(None)

    def sample():
        while not stop.is_set():
            value = rss_bytes(proc.pid)
            if value is not None and value > 0:
                samples.append((time.perf_counter_ns(), value))
            stop.wait(sample_interval)

    reader = threading.Thread(target=listen, daemon=True)
    sampler = threading.Thread(target=sample, daemon=True)
    reader.start()
    if dump is None:
        sampler.start()
    try:
        try:
            first = event.get(timeout=timeout)
        except queue.Empty as error:
            raise ValueError(f"first frame timed out: {log_tail}") from error
        if first is None:
            raise ValueError(f"process ended without first frame marker: {log_tail}")
        if dump is not None:
            return audit_png(dump)
        idle_begin = first + int(idle_delay * 1e9)
        idle_end = idle_begin + int(idle_window * 1e9)
        while time.perf_counter_ns() < idle_end and proc.poll() is None:
            time.sleep(0.01)
        if proc.poll() is not None:
            raise ValueError(f"process exited before idle window closed: {log_tail}")
        selected = [rss for stamp, rss in samples if idle_begin <= stamp <= idle_end]
        measured = [rss for stamp, rss in samples if stamp <= idle_end]
        if len(selected) < 3:
            raise ValueError("fewer than three idle RSS samples")
        return {
            "pid_return_ms": (spawn_return - launch) / 1e6,
            "first_present_marker_ms": (first - launch) / 1e6,
            "sampled_peak_rss_bytes": max(measured),
            "idle_rss_bytes": statistics.median(selected),
            "rss_samples": len(measured),
        }
    finally:
        stop.set()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        reader.join(timeout=2)
        if dump is None:
            sampler.join(timeout=2)
        proc.stderr.close()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("application", type=Path, help="stripped Hello executable or .w3app")
    p.add_argument("--source", type=Path, required=True, help="source for the supplied artifact")
    p.add_argument("--build-receipt", type=Path, required=True, help="traceable build log")
    p.add_argument("--launcher", type=Path, help="shared-runtime host for a .w3app")
    p.add_argument("--shared-runtime", type=Path, help="explicit shared runtime binary")
    p.add_argument("--package", type=Path, help="optional actual distribution archive")
    p.add_argument("--runs", type=int, default=10)
    p.add_argument("--timeout", type=float, default=30)
    p.add_argument("--out", type=Path, required=True, help="new directory for report and audit")
    a = p.parse_args()
    if platform.system() not in ("Darwin", "Linux"):
        p.error("RSS sampling is supported on macOS/Linux")
    if a.runs < 1 or not (0 < a.timeout < 3600):
        p.error("invalid runs or timeout")
    if bool(a.launcher) != bool(a.shared_runtime):
        p.error("shared artifacts require both --launcher and --shared-runtime")
    if a.launcher is not None and platform.system() != "Linux":
        p.error("shared runtime host currently supported on Linux only")
    idle_delay, idle_window, interval = 0.25, 0.5, 0.02
    app = a.application.resolve(strict=True)
    command = [str(app)]
    runtime = None
    if a.launcher is not None:
        command = [str(a.launcher.resolve(strict=True)), "app", str(app)]
        # The host resolves this explicit library, never an implicit install.
        runtime = a.shared_runtime.resolve(strict=True)
    files = {"application": file_record(app), "launcher": file_record(a.launcher),
             "shared_runtime": file_record(a.shared_runtime), "package": file_record(a.package)}
    a.out.mkdir(parents=True, exist_ok=False)
    audit = measure(command, a.timeout, idle_delay, idle_window, interval,
                    dump=(a.out / "first-raster.png").resolve(), runtime=runtime)
    runs = [measure(command, a.timeout, idle_delay, idle_window, interval, runtime=runtime)
            for _ in range(a.runs)]
    report = {
        "protocol": "w3cos-minimal-app-v1",
        "machine": {"os": platform.platform(), "arch": platform.machine()},
        "source": file_record(a.source),
        "build_receipt": file_record(a.build_receipt),
        "files": files,
        "runtime_in_application": a.launcher is None,
        "known_deploy_files_bytes": sum(files[k]["bytes"] for k in
                                        ("application", "launcher", "shared_runtime") if files[k]),
        "sample_interval_ms_requested": interval * 1000,
        "idle_delay_ms": idle_delay * 1000,
        "idle_window_ms": idle_window * 1000,
        "cold_scope": "fresh process; OS caches not flushed; timed runs have no capture",
        "renderer": "cpu",
        "first_present_boundary": "first engine presenter call returned, observed via stderr",
        "display_acknowledgment_ms": None,
        "interaction_ready_ms": None,
        "first_raster_audit": audit,
        "runs": runs,
        "median": {name: statistics.median(r[name] for r in runs) for name in runs[0]},
        "reference_targets": {"standalone_app_bytes": 2_400_000,
                              "idle_rss_bytes": 15_000_000,
                              "first_present_marker_ms": 100}
    }
    (a.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, zlib.error) as exc:
        raise SystemExit(str(exc)) from exc
