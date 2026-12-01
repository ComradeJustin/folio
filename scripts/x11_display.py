from contextlib import contextmanager
import os
import subprocess


@contextmanager
def private_display(env, size):
    reader, writer = os.pipe()
    try:
        server = subprocess.Popen(["Xvfb", "-displayfd", str(writer), "-screen", "0",
                                   f"{size}x24", "-nolisten", "tcp"], pass_fds=(writer,), env=env)
    finally:
        os.close(writer)
    try:
        with os.fdopen(reader) as ready:
            number = ready.readline().strip()
        if not number.isdecimal():
            raise RuntimeError("Xvfb failed before creating a display")
        yield ":" + number
    finally:
        server.terminate()
        server.wait(timeout=10)
