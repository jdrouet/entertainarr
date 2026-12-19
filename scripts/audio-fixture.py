#!/usr/bin/env python3
"""Test-only: writes a FLAC file with tags and no audio frames. Usage: audio-fixture.py OUT TITLE TRACK"""
import struct
import sys

out, title, track = sys.argv[1:]


def block(last, kind, body):
    return bytes([kind | (0x80 if last else 0)]) + len(body).to_bytes(3, "big") + body


rate_channels_bits = (44100 << 44) | (1 << 41) | (15 << 36)
info = bytes([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]) + rate_channels_bits.to_bytes(8, "big") + bytes(16)
comments = [f"TITLE={title}".encode(), f"TRACKNUMBER={track}".encode()]
body = struct.pack("<II", 0, len(comments)) + b"".join(struct.pack("<I", len(c)) + c for c in comments)
with open(out, "wb") as f:
    f.write(b"fLaC" + block(False, 0, info) + block(True, 4, body))
