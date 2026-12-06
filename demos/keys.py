#!/usr/bin/env python3
"""Runs a command in a pseudo-terminal and adds the keys VHS cannot type.

VHS types through a browser terminal that has no function keys, no
Shift+arrows, no Ctrl+PgDn and no mouse. Every tape runs databasetui through
this wrapper (scripts/demos.sh puts it on PATH), which passes everything
through untouched except `Ctrl+]` followed by a code, which it replaces with
the escape sequence of the real key:

    Ctrl+] 1 … 9    F1 … F9        Ctrl+] 0 - =    F10 F11 F12
    Ctrl+] n / p    Ctrl+PgDn / Ctrl+PgUp
    Ctrl+] g / G    Ctrl+Home / Ctrl+End
    Ctrl+] e        End
    Ctrl+] J K H L  Shift+Down / Up / Left / Right
    Ctrl+] j k h l  Alt+Shift+Down / Up / Left / Right
    Ctrl+] F        Alt+Shift+F
    Ctrl+] m<action> <col> <row>[ <col> <row>].    a mouse event (SGR, 1-based
                    cells): c click, C double click, s Shift+click, d drag
                    to the second cell, u / w wheel up / down

In a tape: `Ctrl+]` then `Type "5"` presses F5. Only the standard library.
"""

import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios
import time
import tty

PREFIX = 0x1D  # Ctrl+]

KEYS = {
    "1": "\x1bOP", "2": "\x1bOQ", "3": "\x1bOR", "4": "\x1bOS",
    "5": "\x1b[15~", "6": "\x1b[17~", "7": "\x1b[18~", "8": "\x1b[19~",
    "9": "\x1b[20~", "0": "\x1b[21~", "-": "\x1b[23~", "=": "\x1b[24~",
    "n": "\x1b[6;5~", "p": "\x1b[5;5~", "g": "\x1b[1;5H", "G": "\x1b[1;5F",
    "e": "\x1b[F",
    "J": "\x1b[1;2B", "K": "\x1b[1;2A", "H": "\x1b[1;2D", "L": "\x1b[1;2C",
    "F": "\x1bF",
    "j": "\x1b[1;4B", "k": "\x1b[1;4A", "h": "\x1b[1;4D", "l": "\x1b[1;4C",
}

STEP = 0.035  # seconds between the steps of a drag or a double click


def sgr(button, col, row, press=True):
    return f"\x1b[<{button};{col};{row}{'M' if press else 'm'}"


def mouse(spec):
    """Timed writes [(delay, text)] for one `m…` code (without the `.`)."""
    action, *nums = spec.split()
    n = [int(x) for x in nums]
    if action == "c":
        return [(0, sgr(0, n[0], n[1]) + sgr(0, n[0], n[1], False))]
    if action == "s":
        return [(0, sgr(4, n[0], n[1]) + sgr(4, n[0], n[1], False))]
    if action == "C":
        click = sgr(0, n[0], n[1]) + sgr(0, n[0], n[1], False)
        return [(0, click), (STEP, click)]
    if action in ("u", "w"):
        return [(0, sgr(64 if action == "u" else 65, n[0], n[1]))]
    if action == "d":
        (c1, r1, c2, r2) = n
        steps = max(abs(c2 - c1), abs(r2 - r1), 1)
        out = [(0, sgr(0, c1, r1))]
        for i in range(1, steps + 1):
            c = c1 + round((c2 - c1) * i / steps)
            r = r1 + round((r2 - r1) * i / steps)
            out.append((STEP, sgr(32, c, r)))
        out.append((STEP, sgr(0, c2, r2, False)))
        return out
    return []


def winsize(fd):
    return fcntl.ioctl(fd, termios.TIOCGWINSZ, b"\0" * 8)


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: keys.py <command> [args…]")
    pid, child = pty.fork()
    if pid == 0:
        os.execvp(sys.argv[1], sys.argv[1:])

    stdin, stdout = sys.stdin.fileno(), sys.stdout.fileno()

    def resize(*_):
        fcntl.ioctl(child, termios.TIOCSWINSZ, winsize(stdin))

    resize()
    signal.signal(signal.SIGWINCH, resize)
    saved = termios.tcgetattr(stdin)
    tty.setraw(stdin)

    pending = []  # [(when, bytes)] waiting to be written to the child
    code = None  # the code after a Ctrl+], while it is being read
    try:
        while True:
            now = time.monotonic()
            while pending and pending[0][0] <= now:
                os.write(child, pending.pop(0)[1])
            timeout = max(0, pending[0][0] - now) if pending else None
            try:
                ready, _, _ = select.select([stdin, child], [], [], timeout)
            except InterruptedError:
                continue
            if child in ready:
                try:
                    data = os.read(child, 65536)
                except OSError:
                    break
                if not data:
                    break
                os.write(stdout, data)
            if stdin in ready:
                data = os.read(stdin, 4096)
                if not data:
                    break
                plain = bytearray()
                for b in data:
                    if code is None:
                        if b == PREFIX:
                            code = ""
                        else:
                            plain.append(b)
                        continue
                    code += chr(b)
                    if code.startswith("m"):
                        if not code.endswith("."):
                            continue
                        when = time.monotonic()
                        if plain:
                            pending.append((when, bytes(plain)))
                            plain = bytearray()
                        for delay, text in mouse(code[1:-1]):
                            when += delay
                            pending.append((when, text.encode()))
                    elif code in KEYS:
                        plain += KEYS[code].encode()
                    code = None
                if plain:
                    if pending:
                        pending.append((pending[-1][0], bytes(plain)))
                    else:
                        os.write(child, bytes(plain))
    finally:
        termios.tcsetattr(stdin, termios.TCSADRAIN, saved)
    _, status = os.waitpid(pid, 0)
    sys.exit(os.waitstatus_to_exitcode(status))


if __name__ == "__main__":
    main()
