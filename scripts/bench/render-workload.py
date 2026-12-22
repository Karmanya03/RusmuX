#!/usr/bin/env python3
"""Emit deterministic PTY rendering workloads for manual terminal comparisons."""

from __future__ import annotations

import argparse
import sys


def emit_stream(lines: int) -> None:
    output = sys.stdout.buffer
    output.write(b"RusmuX PTY workload: sustained ANSI output\r\n")
    for index in range(lines):
        color = index % 256
        output.write(
            f"\x1b[38;5;{color}m{index:08d} ".encode()
            + b"build/test/security output: 0123456789abcdef " * 2
            + b"\x1b[0m\r\n"
        )


def emit_unicode(lines: int) -> None:
    output = sys.stdout.buffer
    samples = ("ASCII", "café", "e\u0301", "漢字", "λЖΩ", "🙂🚀", "┌─┬─┐", "█▓▒░")
    output.write(b"RusmuX PTY workload: Unicode and fallback glyphs\r\n")
    for index in range(lines):
        sample = samples[index % len(samples)]
        output.write(f"{index:08d} {sample} | {sample * 4}\r\n".encode("utf-8"))


def emit_colors(lines: int) -> None:
    output = sys.stdout.buffer
    output.write(b"RusmuX PTY workload: color and attribute updates\r\n")
    for index in range(lines):
        red = (index * 17) % 256
        green = (index * 29) % 256
        blue = (index * 47) % 256
        output.write(
            f"\x1b[38;2;{red};{green};{blue}m\x1b[48;5;{index % 256}m"
            f"{index:08d} RGB and indexed colors bold \x1b[1mword\x1b[0m\r\n".encode()
        )


def emit_prompts(lines: int) -> None:
    output = sys.stdout.buffer
    for index in range(lines):
        output.write(f"\r\x1b[2Krusmux-bench:{index:08d} > ".encode())
        output.flush()
    output.write(b"\r\x1b[2Kworkload complete\r\n")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "mode", choices=("stream", "unicode", "colors", "prompts"),
        help="output pattern to run",
    )
    parser.add_argument(
        "--lines", type=int, default=20_000,
        help="number of lines or prompt updates (1-1000000; default: 20000)",
    )
    args = parser.parse_args()
    if not 1 <= args.lines <= 1_000_000:
        parser.error("--lines must be between 1 and 1000000")

    emit = {
        "stream": emit_stream,
        "unicode": emit_unicode,
        "colors": emit_colors,
        "prompts": emit_prompts,
    }[args.mode]
    try:
        emit(args.lines)
        sys.stdout.buffer.flush()
    except BrokenPipeError:
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
