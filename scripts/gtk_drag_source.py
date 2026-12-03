"""A GTK application that offers its command-line files as a desktop drag."""
from pathlib import Path
import sys

import gi

gi.require_versions({"Gdk": "3.0", "Gtk": "3.0"})
from gi.repository import Gdk, Gtk


uris = [Path(path).resolve().as_uri() for path in sys.argv[1:]]
window = Gtk.Window(title="Folio file drop test")
window.set_default_size(160, 72)
source = Gtk.EventBox()
source.add(Gtk.Label(label="Drag files"))
source.drag_source_set(Gdk.ModifierType.BUTTON1_MASK,
                       [Gtk.TargetEntry.new("text/uri-list", 0, 0)], Gdk.DragAction.COPY)
source.connect("drag-data-get", lambda widget, context, selection, info, time: selection.set_uris(uris))
source.connect("drag-end", lambda *_: Gtk.main_quit())
window.connect("destroy", lambda *_: Gtk.main_quit())
window.add(source)
window.show_all()
Gtk.main()
