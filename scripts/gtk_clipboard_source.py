"""Offer a PNG, a file selection, text, or text with a PNG from a separate GTK process."""
from pathlib import Path
import sys

import gi

gi.require_versions({"Gtk": "4.0", "Gdk": "4.0"})
from gi.repository import Gdk, Gio, GLib, Gtk


path = Path(sys.argv[1]).resolve()
app = Gtk.Application(application_id="org.folio.ClipboardTest", flags=Gio.ApplicationFlags.NON_UNIQUE)


def activate(app):
    window = Gtk.ApplicationWindow(application=app, title="Clipboard source")
    window.set_default_size(160, 72)
    keys = Gtk.EventControllerKey()

    def publish(controller, key, code, modifiers):
        text = {"text/plain;charset=utf-8": b"clipboard text"}
        if key == Gdk.KEY_1:
            offers = {"image/png": path.read_bytes()}
        elif key == Gdk.KEY_2:
            offers = {**text, "text/uri-list": (path.as_uri() + "\r\n").encode()}
        elif key == Gdk.KEY_3:
            offers = text
        elif key == Gdk.KEY_4:
            offers = {"text/plain;charset=utf-8": b"cell text", "image/png": path.read_bytes()}
        else:
            return False
        providers = [Gdk.ContentProvider.new_for_bytes(mime, GLib.Bytes.new(data))
                     for mime, data in offers.items()]
        window.get_clipboard().set_content(Gdk.ContentProvider.new_union(providers))
        window.set_title(f"Copied {chr(key)}")
        return True

    keys.connect("key-pressed", publish)
    window.add_controller(keys)
    window.present()


app.connect("activate", activate)
sys.exit(app.run([]))
