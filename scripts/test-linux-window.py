"""Do a test of window management, file drops, and clipboard paste in a private Sway session."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from x11_display import private_display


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


def test_file_drop(ipc, env, display, scratch, vault, target):
    originals = [scratch / "Chart one.png", scratch / "Chart two.png"]
    for path in originals:
        shutil.copyfile(Path(__file__).resolve().parents[1] / "docs/note.png", path)
    source = subprocess.Popen([sys.executable, Path(__file__).with_name("gtk_drag_source.py"), *originals],
                              env=dict(env, GDK_BACKEND="wayland"))
    try:
        def source_node():
            return next((n for n in descendants(ipc("-t", "get_tree")) if n.get("pid") == source.pid), None)

        node = wait_for(source_node, "GTK drag source")
        ipc(f'[con_id={node["id"]}] move absolute position 20 px 180 px')
        rect = wait_for(lambda: (r := source_node()["rect"])["x"] == 20 and r, "drag source position")
        start = (rect["x"] + rect["width"] // 2, rect["y"] + rect["height"] // 2)
        end = (target["x"] + target["width"] // 2, target["y"] + target["height"] // 2)

        def pointer(*args):
            subprocess.run(["xdotool", *map(str, args)], env=dict(env, DISPLAY=display), check=True)

        pointer("mousemove", *start)
        pointer("mousedown", 1)
        pointer("mousemove", start[0] + 12, start[1])
        time.sleep(0.1)
        for step in range(1, 17):
            x, y = (a + (b - a) * step // 16 for a, b in zip(start, end))
            pointer("mousemove", x, y)
            time.sleep(0.04)
        pointer("mouseup", 1)
        wait_for(lambda: (vault / "assets").is_dir() and len(list((vault / "assets").glob("*.png"))) == 2,
                 "both dragged images in the vault")
        assert source.wait(timeout=10) == 0
        for original in originals:
            copy, = (vault / "assets").glob(original.stem.replace(" ", "-") + "-*.png")
            assert copy.read_bytes() == original.read_bytes()
            wait_for(lambda: f"![](assets/{copy.name})" in (vault / "inbox.md").read_text(),
                     "image link saved in the open note")
    finally:
        if source.poll() is None:
            source.terminate()
            source.wait(timeout=10)


def test_clipboard(ipc, env, display, scratch, vault, target_id):
    original = scratch / "Clipboard chart.png"
    shutil.copyfile(Path(__file__).resolve().parents[1] / "docs/note.png", original)
    script = Path(__file__).with_name("gtk_clipboard_source.py")
    source = subprocess.Popen([sys.executable, script, original], env=dict(env, GDK_BACKEND="wayland"))
    try:
        def source_node():
            if source.poll() is not None:
                raise RuntimeError(f"Clipboard source exited with status {source.returncode}")
            return next((n for n in descendants(ipc("-t", "get_tree")) if n.get("pid") == source.pid), None)

        def keys(*chords):
            subprocess.run(["xdotool", "key", *chords], env=dict(env, DISPLAY=display), check=True)

        source_id = wait_for(source_node, "GTK clipboard source")["id"]
        def paste(offer, *chords):
            ipc(f"[con_id={source_id}] focus")
            wait_for(lambda: source_node()["focused"], "clipboard source focus")
            keys(str(offer))
            wait_for(lambda: source_node()["name"] == f"Copied {offer}", "clipboard ownership")
            ipc(f"[con_id={target_id}] focus")
            wait_for(lambda: any(n.get("id") == target_id and n["focused"]
                                 for n in descendants(ipc("-t", "get_tree"))), "Folio focus")
            keys(*chords)

        note = vault / "inbox.md"
        paste(1, "Escape", "p")
        image = wait_for(lambda: next((vault / "assets").glob("pasted-*.png"), None), "pasted PNG")
        link = f"![](assets/{image.name})"
        wait_for(lambda: link in note.read_text(), "pasted PNG link saved in the note")
        def rgba(file):
            return subprocess.check_output(["convert", str(file), "-depth", "8", "rgba:-"], env=env)
        assert rgba(image) == rgba(original)
        paste(2, "p")
        image = wait_for(lambda: next((vault / "assets").glob("Clipboard-chart-*.png"), None), "copied file")
        assert image.read_bytes() == original.read_bytes()
        wait_for(lambda: f"![](assets/{image.name})" in note.read_text(), "copied file link")
        assert "clipboard text" not in note.read_text()
        paste(3, "a", "ctrl+v", "Escape")
        wait_for(lambda: "clipboard text" in note.read_text(), "plain text pasted in Insert mode")
        pictures = sorted((vault / "assets").glob("pasted-*.png"))
        paste(4, "p")
        wait_for(lambda: "cell text" in note.read_text(), "text pasted rather than its picture")
        assert sorted((vault / "assets").glob("pasted-*.png")) == pictures
    finally:
        if source.poll() is None:
            source.terminate()
        source.wait(timeout=10)


def test_window(gui, scratch, display):
    env = dict(os.environ)
    for name in ("DISPLAY", "WAYLAND_DISPLAY", "SWAYSOCK", "I3SOCK"):
        env.pop(name, None)
    env.update(XDG_RUNTIME_DIR=str(scratch), WLR_BACKENDS="x11",
               WLR_RENDERER="pixman", WLR_LIBINPUT_NO_DEVICES="1",
               FOLIO_CONFIG_DIR=str(scratch / "config"))
    config = scratch / "sway.conf"
    config.write_text("output * mode 1280x720\ndefault_border none\ndefault_floating_border none\n"
                      "floating_minimum_size 1 x 1\nfor_window [all] floating enable\nxwayland disable\n")
    sway = subprocess.Popen(["sway", "-c", str(config)], env=dict(env, DISPLAY=display))
    try:
        sock = wait_for(lambda: next(scratch.glob("sway-ipc.*.sock"), None), "Sway IPC")
        wayland = wait_for(lambda: next((p for p in scratch.glob("wayland-*") if p.is_socket()), None),
                           "Wayland display")
        env["WAYLAND_DISPLAY"] = wayland.name
        def ipc(*args):
            return json.loads(subprocess.check_output(["swaymsg", "-s", str(sock), "-r", *args], env=env))
        vault = scratch / "notes"
        vault.mkdir()
        state = Path(env["FOLIO_CONFIG_DIR"]) / "window"
        state.parent.mkdir()
        state.write_text("210 150 normal\n")
        app = subprocess.Popen([gui, str(vault)], env=env)
        try:
            previous = None

            def window():
                nonlocal previous
                if app.poll() is not None:
                    raise RuntimeError(f"Folio exited with status {app.returncode}")
                node = next((n for n in descendants(ipc("-t", "get_tree")) if n.get("pid") == app.pid), None)
                if node:
                    geometry = (node["rect"], node["window_rect"], node["fullscreen_mode"])
                    if geometry != previous:
                        print(f"Folio window: {geometry}", flush=True)
                        previous = geometry
                return node

            def size(node):
                return node["rect"]["width"], node["rect"]["height"]

            def pixels(region):
                return subprocess.check_output(["grim", "-g", region, "-t", "ppm", "-"],
                                               env=env, timeout=8)

            node = wait_for(window, "Folio window")
            assert node["app_id"] == "folio-gui", node
            def command(action):
                reply = ipc(f'[con_id={node["id"]}] {action}')
                assert reply[0]["success"], reply
            assert node["floating"].endswith("_on"), node
            wait_for(lambda: size(window()) == (210, 150), "saved window size")
            corner = "40,40 12x12"
            edge = "775,360 12x12"
            background = pixels(corner)
            assert pixels(edge) == background
            command("fullscreen enable")
            wait_for(lambda: (w := window())["fullscreen_mode"] and size(w) == (1280, 720),
                     "fullscreen at the output's native size")
            wait_for(lambda: pixels(corner) != background, "fullscreen frame on the output")
            # Let Folio process the configure event and the redraws that follow.
            for _ in range(12):
                time.sleep(0.1)
                assert window()["fullscreen_mode"], "Folio cancelled compositor fullscreen"
            command("fullscreen disable")
            wait_for(lambda: (w := window())["fullscreen_mode"] == 0 and size(w) == (210, 150),
                     "restored floating geometry")
            wait_for(lambda: pixels(edge) == background, "restored floating frame")
            command("resize set width 310 px height 235 px")
            wait_for(lambda: size(window()) == (310, 235),
                     "compositor resize below the old minimum")
            wait_for(lambda: pixels(edge) != background, "resized frame on the output")
            test_file_drop(ipc, env, display, scratch, vault, window()["rect"])
            test_clipboard(ipc, env, display, scratch, vault, node["id"])
            command("kill")
            assert app.wait(timeout=15) == 0
            saved = state.read_text().split()
            assert saved == ["310", "235", "normal"], saved
        finally:
            if app.poll() is None:
                app.terminate()
                app.wait(timeout=10)
    finally:
        sway.terminate()
        sway.wait(timeout=10)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory, private_display(os.environ, "1280x720") as display:
        test_window(Path(sys.argv[1]).resolve(), Path(directory), display)
