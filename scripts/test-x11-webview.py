"""Check native WebKit rendering under Xvfb. GTK criticals fail the test."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def test_webview(gui, scratch):
    env = dict(os.environ)
    env.pop("WAYLAND_DISPLAY", None)
    env.update(GDK_BACKEND="x11", XDG_SESSION_TYPE="x11", G_DEBUG="fatal-criticals",
               FOLIO_CONFIG_DIR=str(scratch / "config"), XDG_RUNTIME_DIR=str(scratch))
    vault = scratch / "notes"
    assets = vault / "assets"
    assets.mkdir(parents=True)
    (assets / "run-1.html").write_text('<body style="margin:0"><div style="height:110px;'
                                       'background:rgb(35,196,79)">WebKit</div></body>')
    note = vault / "lab.md"
    note.write_text("# Lab\n\n```python\ntable\n```\n```output\na table\n```\n"
                    "[output](assets/run-1.html)\n\nafter\n")
    # A note path is opened in its enclosing vault.
    (vault / ".folio").mkdir()
    reader, writer = os.pipe()
    display = subprocess.Popen(["Xvfb", "-displayfd", str(writer), "-screen", "0",
                                "1024x768x24", "-nolisten", "tcp"], pass_fds=(writer,), env=env)
    os.close(writer)
    try:
        with os.fdopen(reader) as fd:
            env["DISPLAY"] = ":" + fd.readline().strip()
        app = subprocess.Popen([gui, "--exit-after-ms", "13000", note], env=env)
        try:
            pixels = 0
            deadline = time.monotonic() + 20
            while app.poll() is None and time.monotonic() < deadline:
                data = subprocess.check_output(["import", "-window", "root", "-depth", "8", "rgb:-"],
                                               env=env, timeout=8)
                pixels = data.count(bytes((35, 196, 79)))
                if pixels > 1000:
                    break
                time.sleep(0.2)
            assert app.wait(timeout=20) == 0, "GUI failed with an embedded WebKit page"
            assert pixels > 1000, f"Only {pixels} pixels of the HTML element rendered"
            print(f"Verified {pixels} WebKit pixels", flush=True)
        finally:
            if app.poll() is None:
                app.terminate()
                app.wait(timeout=10)
    finally:
        display.terminate()
        display.wait(timeout=10)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        test_webview(Path(sys.argv[1]).resolve(), Path(directory))
