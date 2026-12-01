"""Exercise compositor-originated requests against a private headless Sway instance."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def descendants(node):
    yield node
    for child in node["nodes"] + node.get("floating_nodes", []):
        yield from descendants(child)


def wait_for(check, description):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {description}")


def test_window(gui, scratch):
    env = dict(os.environ)
    for name in ("DISPLAY", "WAYLAND_DISPLAY", "SWAYSOCK", "I3SOCK"):
        env.pop(name, None)
    env.update(XDG_RUNTIME_DIR=str(scratch), WLR_BACKENDS="headless",
               WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1",
               FOLIO_CONFIG_DIR=str(scratch / "config"))
    config = scratch / "sway.conf"
    config.write_text("output * mode 1280x720\ndefault_border none\ndefault_floating_border none\nfloating_minimum_size 1 x 1\nxwayland disable\n")
    sway = subprocess.Popen(["sway", "-c", str(config)], env=env)
    try:
        sock = wait_for(lambda: next(scratch.glob("sway-ipc.*.sock"), None), "Sway IPC")
        display = wait_for(lambda: next((p for p in scratch.glob("wayland-*") if p.is_socket()), None),
                           "Wayland display")
        env["WAYLAND_DISPLAY"] = display.name
        def ipc(*args):
            return json.loads(subprocess.check_output(["swaymsg", "-s", str(sock), "-r", *args], env=env))
        vault = scratch / "notes"
        vault.mkdir()
        app = subprocess.Popen([gui, str(vault)], env=env)
        try:
            def window():
                if app.poll() is not None:
                    raise RuntimeError(f"Folio exited with status {app.returncode}")
                return next((n for n in descendants(ipc("-t", "get_tree")) if n.get("pid") == app.pid), None)
            node = wait_for(window, "Folio window")
            def command(action):
                reply = ipc(f'[con_id={node["id"]}] {action}')
                assert reply[0]["success"], reply
            command("floating enable")
            wait_for(lambda: window().get("floating") == "user_on" and window()["rect"]["width"] < 1280,
                     "floating configure to finish")
            command("resize set width 310 px height 235 px")
            wait_for(lambda: window()["rect"]["width"] == 310 and window()["rect"]["height"] == 235,
                     "compositor resize below the old minimum")
            command("fullscreen enable")
            wait_for(lambda: window()["fullscreen_mode"], "compositor fullscreen")
            # Allow Folio to process the configure event and subsequent redraws.
            for _ in range(12):
                time.sleep(0.1)
                assert window()["fullscreen_mode"], "Folio cancelled compositor fullscreen"
            command("fullscreen disable")
            wait_for(lambda: not window()["fullscreen_mode"] and window()["rect"]["width"] == 310,
                     "restored floating geometry")
            command("kill")
            assert app.wait(timeout=15) == 0
        finally:
            if app.poll() is None:
                app.terminate()
                app.wait(timeout=10)
    finally:
        sway.terminate()
        sway.wait(timeout=10)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        test_window(Path(sys.argv[1]).resolve(), Path(directory))
