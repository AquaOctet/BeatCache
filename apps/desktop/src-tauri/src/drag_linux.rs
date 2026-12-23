//! GTK file drag for Linux. The `drag` crate (2.1.1) cannot be used here: it
//! disconnects its data handler as soon as the button is released, before the
//! drop target asks for the files, so every drop arrives empty. It also puts
//! paths into `file://` URIs unescaped, which breaks names such as
//! `Bass C#.wav`.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use gtk::{
    gdk::{self, prelude::*},
    gdk_pixbuf,
    glib::{self, translate::*},
    prelude::*,
};

/// Starts a copy drag of `files` from `window`; the mouse button must be held.
/// `on_end` is called once, after the target has read the data or the drag
/// was cancelled, with `Dropped` or `Cancel` and the pointer position.
pub fn start(
    window: &gtk::ApplicationWindow,
    files: &[PathBuf],
    icon_png: &[u8],
    on_end: impl Fn(String, i32, i32) + 'static,
) -> Result<(), String> {
    let uris = files
        .iter()
        .map(|f| glib::filename_to_uri(f, None).map(String::from))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    let targets = gtk::TargetList::new(&[]);
    targets.add_uri_targets(0);

    let failed = Rc::new(Cell::new(false));
    let handlers = Rc::new(RefCell::new(Vec::new()));
    let mut ids = vec![
        window.connect_drag_data_get(move |_, _, data, _, _| {
            let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
            data.set_uris(&uris);
        }),
        window.connect_drag_failed({
            let failed = Rc::clone(&failed);
            move |_, _, _| {
                failed.set(true);
                glib::Propagation::Proceed
            }
        }),
    ];
    // `drag-end` comes last in every case, so only it cleans up.
    ids.push(window.connect_drag_end({
        let handlers = Rc::clone(&handlers);
        move |window, _| {
            for id in handlers.take() {
                window.disconnect(id);
            }
            release_button(window.upcast_ref());
            let (x, y) = pointer(window).unwrap_or_default();
            let result = if failed.get() { "Cancel" } else { "Dropped" };
            on_end(result.to_string(), x, y);
        }
    }));
    handlers.replace(ids);

    let button = gdk::ffi::GDK_BUTTON_PRIMARY;
    let context =
        window.drag_begin_with_coordinates(&targets, gdk::DragAction::COPY, button, None, -1, -1);
    let Some(context) = context else {
        for id in handlers.take() {
            window.disconnect(id);
        }
        return Err("GTK did not start the drag".into());
    };
    if let Some(icon) = pixbuf(icon_png) {
        context.drag_set_icon_pixbuf(&icon, 0, 0);
    }
    Ok(())
}

fn pixbuf(png: &[u8]) -> Option<gdk_pixbuf::Pixbuf> {
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.write(png).ok()?;
    loader.close().ok()?;
    loader.pixbuf()
}

/// Whether the primary button is down, as far as the display can tell.
pub fn button_held(window: &gtk::ApplicationWindow) -> bool {
    let device = window.display().default_seat().and_then(|s| s.pointer());
    let (Some(device), Some(surface)) = (device, window.window()) else {
        return true;
    };
    let (_, _, _, state) = surface.device_position(&device);
    state.contains(gdk::ModifierType::BUTTON1_MASK)
}

fn pointer(window: &gtk::ApplicationWindow) -> Option<(i32, i32)> {
    let (_, x, y) = window.display().default_seat()?.pointer()?.position();
    Some((x, y))
}

/// Tells the web view that the mouse button is up. The drag swallowed the real
/// release, and without one WebKit ignores the next press, so every second
/// drag would be lost.
fn release_button(window: &gtk::Widget) {
    let Some(target) = web_view(window).and_then(|w| w.window()) else {
        return;
    };
    let Some(device) = window.display().default_seat().and_then(|s| s.pointer()) else {
        return;
    };
    // SAFETY: the event is allocated by GDK with the type whose fields are set
    // here, it owns the window reference it is given, and `from_glib_full`
    // hands ownership to `event`, which frees both.
    let mut event: gdk::Event = unsafe {
        let raw = gdk::ffi::gdk_event_new(gdk::ffi::GDK_BUTTON_RELEASE);
        let button = &mut *raw.cast::<gdk::ffi::GdkEventButton>();
        button.window = target.to_glib_full();
        button.button = gdk::ffi::GDK_BUTTON_PRIMARY as u32;
        button.state = gdk::ffi::GDK_BUTTON1_MASK;
        // Outside the page, so nothing there counts as clicked.
        button.x = -1.0;
        button.y = -1.0;
        gdk::ffi::gdk_event_set_device(raw, device.to_glib_none().0);
        from_glib_full(raw)
    };
    gtk::main_do_event(&mut event);
}

fn web_view(widget: &gtk::Widget) -> Option<gtk::Widget> {
    if widget.type_().name() == "WebKitWebView" {
        return Some(widget.clone());
    }
    let children = widget.downcast_ref::<gtk::Container>()?.children();
    children.iter().find_map(web_view)
}
