"""A window that reports every file dropped on it as `ok <uri>` or `bad <uri>`."""

import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gio, Gtk
w = Gtk.Window(title="DropTarget")
w.set_default_size(300, 300)
box = Gtk.EventBox()
w.add(box)
box.drag_dest_set(Gtk.DestDefaults.ALL, [], Gdk.DragAction.COPY)
box.drag_dest_add_uri_targets()
def received(_w, _c, _x, _y, data, _i, _t):
    for uri in data.get_uris() or ["nothing"]:
        ok = uri != "nothing" and Gio.File.new_for_uri(uri).query_exists(None)
        print("ok" if ok else "bad", uri, flush=True)
box.connect("drag-data-received", received)
w.show_all()
w.move(1250, 100)
Gtk.main()
