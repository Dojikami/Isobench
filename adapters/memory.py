"""Sample shared physical memory outside the workload. No service credentials."""
import argparse
import ctypes
import json
import math
import os
from pathlib import Path
import sys
import time


def reader():
    if os.name == "nt":
        class Memory(ctypes.Structure):
            _fields_ = [("size", ctypes.c_uint32), ("load", ctypes.c_uint32),
                        ("total", ctypes.c_uint64), ("available", ctypes.c_uint64),
                        ("unused", ctypes.c_uint64 * 5)]

        status = ctypes.WinDLL("kernel32", use_last_error=True).GlobalMemoryStatusEx
        status.argtypes = [ctypes.POINTER(Memory)]
        status.restype = ctypes.c_int
        data = Memory()
        data.size = ctypes.sizeof(data)

        def windows():
            if not status(ctypes.byref(data)):
                raise ctypes.WinError(ctypes.get_last_error())
            return data.total, data.available
        return "GlobalMemoryStatusEx", windows
    if sys.platform.startswith("linux"):
        def linux():
            fields = {}
            for line in Path("/proc/meminfo").read_text(encoding="ascii").splitlines():
                if line.startswith(("MemAvailable:", "MemTotal:")):
                    key, amount, unit = line.split()
                    if unit != "kB":
                        raise ValueError("unexpected meminfo units")
                    fields[key] = int(amount) * 1024
            return fields["MemTotal:"], fields["MemAvailable:"]
        return "meminfo", linux
    raise RuntimeError("unsupported memory source")


def collect(directory, sources, resource, clock, period_ns, window):
    if (not 1 <= len(sources) <= 8 or len(set(sources)) != len(sources)
            or not 1 <= window <= 4096 or not 1_000_000 <= period_ns <= 60_000_000_000):
        raise ValueError("invalid sampling bounds")
    origin, measure = reader()
    directory.mkdir(mode=0o700)
    resolution = math.ceil(time.get_clock_info("monotonic").resolution * 1e9)
    deadline = time.monotonic_ns()
    total = None
    for number, source in enumerate(sources):
        peak_cost = 0
        with (directory / f"{number}.jsonl").open("xb") as readings, (
                directory / f"{number}.times").open("x", encoding="ascii") as times:
            for seq in range(1, window + 1):
                delay = deadline - time.monotonic_ns()
                if delay > 0:
                    time.sleep(delay / 1e9)
                before = time.monotonic_ns()
                current, available = measure()
                after = time.monotonic_ns()
                if not 0 <= available <= current or current <= 0 or total not in (None, current):
                    raise ValueError("memory capacity changed or reading invalid")
                total = current
                peak_cost = max(peak_cost, after - before)
                times.write(f"{deadline} {before} {after} {current} {available}\n")
                event = dict(schema="observation/1", source=source, seq=str(seq), clock=clock,
                             resource=resource, event="occupied_bytes", value=str(current - available),
                             unit="bytes", t_ns=str((before + after) // 2))
                readings.write(json.dumps(event, separators=(",", ":")).encode() + b"\n")
                if seq % 64 == 0:
                    readings.flush()
                deadline = max(deadline + period_ns, after)
        print(json.dumps(dict(source=source, index=number, tail=window, origin=origin,
                              capacity=str(total), resolution_ns=resolution,
                              worst_read_ns=str(peak_cost))), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("sources", nargs="+")
    parser.add_argument("--resource", required=True)
    parser.add_argument("--clock", required=True)
    parser.add_argument("--period-ms", type=int, required=True)
    parser.add_argument("--window", type=int, required=True)
    a = parser.parse_args()
    collect(a.directory, a.sources, a.resource, a.clock, a.period_ms * 1_000_000, a.window)
