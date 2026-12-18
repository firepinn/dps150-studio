#!/usr/bin/env python3
"""A simulated DPS-150 on a serial device, for screenshots and manual tests.

Answers the status request, the model/firmware/hardware queries and the
setpoint/output/limit writes, and pushes output readings five times a second
with a resistive load on the output (constant current when the load would
draw more than the current limit).

Usage: sim_dps150.py DEVICE [LOAD_OHMS]   (e.g. one end of a socat pty pair)
"""

import math
import os
import struct
import sys
import termios
import time
import tty

dev = sys.argv[1]
load = float(sys.argv[2]) if len(sys.argv) > 2 else 8.0

state = {
    "input": 20.1,
    "set_v": 12.0,
    "set_a": 1.2,
    "temp": 31.4,
    "presets": [(3.3, 0.5), (5.0, 1.0), (12.0, 1.2), (9.0, 2.0), (15.0, 0.8), (24.0, 3.0)],
    "limits": [31.0, 5.2, 155.0, 80.0, 4.5],
    "limit_max": [31.0, 5.2, 155.0, 80.0, 30.0],
    "brightness": 10,
    "metering": 1,
    "ah": 0.0,
    "wh": 0.0,
    "output": 0,
    "protection": 0,
    "max_v": 30.0,
    "max_a": 5.1,
}
t0 = time.time()


def frame(reg, payload):
    s = (reg + len(payload) + sum(payload)) & 0xFF
    return bytes([0xF0, 0xA1, reg, len(payload)]) + payload + bytes([s])


def f32(*v):
    return b"".join(struct.pack("<f", x) for x in v)


def measured():
    if not state["output"]:
        return 0.0, 0.0, 0.0, 1
    # A load that warms up a little: the resistance creeps over time.
    r = load * (1.0 + 0.03 * math.sin((time.time() - t0) / 7.0))
    i = state["set_v"] / r
    if i > state["set_a"]:
        i = state["set_a"]
        v = i * r
        cv = 0
    else:
        v = state["set_v"]
        cv = 1
    v += 0.004 * math.sin(time.time() * 3.1)
    i += 0.0006 * math.sin(time.time() * 2.3)
    return v, i, v * i, cv


def read_all():
    v, i, w, cv = measured()
    s = state
    floats = [s["input"], s["set_v"], s["set_a"], v, i, w, s["temp"]]
    for pv, pa in s["presets"]:
        floats += [pv, pa]
    floats += s["limits"]
    b = f32(*floats)
    b += bytes([s["brightness"], 0, s["metering"]])
    b += f32(s["ah"], s["wh"])
    b += bytes([s["output"], s["protection"], cv, 0])
    b += f32(s["max_v"], s["max_a"], *s["limit_max"])
    assert len(b) == 139, len(b)
    return frame(255, b)


def handle(cmd, reg, payload):
    out = b""
    if cmd == 0xA1:
        if reg == 255:
            out += read_all()
        elif reg == 222:
            out += frame(222, b"DPS-150")
        elif reg == 223:
            out += frame(223, b"V1.0")
        elif reg == 224:
            out += frame(224, b"V1.6")
    elif cmd == 0xB1:
        if reg in (193, 194) and len(payload) == 4:
            state["set_v" if reg == 193 else "set_a"] = struct.unpack("<f", payload)[0]
        elif 197 <= reg <= 208 and len(payload) == 4:
            k = (reg - 197) // 2
            v, a = state["presets"][k]
            x = struct.unpack("<f", payload)[0]
            state["presets"][k] = (x, a) if reg % 2 == 1 else (v, x)
        elif 209 <= reg <= 213 and len(payload) == 4:
            state["limits"][reg - 209] = struct.unpack("<f", payload)[0]
        elif reg == 214:
            state["brightness"] = payload[0]
        elif reg == 216:
            state["metering"] = payload[0]
        elif reg == 219:
            state["output"] = payload[0]
            out += frame(219, bytes([state["output"]]))
    return out


fd = os.open(dev, os.O_RDWR | os.O_NOCTTY)
tty.setraw(fd)
attrs = termios.tcgetattr(fd)
attrs[6][termios.VMIN] = 0
attrs[6][termios.VTIME] = 1
termios.tcsetattr(fd, termios.TCSANOW, attrs)

buf = b""
last_push = 0.0
while True:
    chunk = os.read(fd, 256)
    buf += chunk
    while len(buf) >= 5:
        if buf[0] != 0xF1:
            buf = buf[1:]
            continue
        n = buf[3]
        if len(buf) < 5 + n:
            break
        cmd, reg, payload = buf[1], buf[2], buf[4 : 4 + n]
        buf = buf[5 + n :]
        reply = handle(cmd, reg, payload)
        if reply:
            os.write(fd, reply)
    now = time.time()
    if now - last_push >= 0.2:
        last_push = now
        v, i, w, cv = measured()
        if state["output"]:
            state["ah"] += i * 0.2 / 3600
            state["wh"] += w * 0.2 / 3600
        msg = frame(195, f32(v, i, w)) + frame(221, bytes([cv])) + frame(192, f32(state["input"]))
        msg += frame(217, f32(state["ah"])) + frame(218, f32(state["wh"])) + frame(196, f32(state["temp"]))
        os.write(fd, msg)
