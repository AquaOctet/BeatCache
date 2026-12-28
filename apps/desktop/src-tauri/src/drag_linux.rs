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

thread_local! {
    /// The signal handlers of the last drag, unless it has ended.
    static HANDLERS: RefCell<Vec<glib::SignalHandlerId>> = const { RefCell::new(Vec::new()) };
}

fn disconnect_handlers(window: &gtk::ApplicationWindow) {
    for id in HANDLERS.take() {
        window.disconnect(id);
    }
}

/// Starts a copy drag of `files` from `window`; the mouse button must be held.
/// `on_end` is called after the target has read the data or the drag was
/// cancelled, with `Dropped` or `Cancel` and the pointer position. On Wayland
/// it may never be called after a drop on an X11 program.
pub fn start(
    window: &gtk::ApplicationWindow,
    files: &[PathBuf],
    icon: &tauri::image::Image,
    on_end: impl Fn(String, i32, i32) + 'static,
) -> Result<(), String> {
    let uris = files
        .iter()
        .map(|f| glib::filename_to_uri(f, None).map(String::from))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    disconnect_handlers(window);
    let targets = gtk::TargetList::new(&[]);
    targets.add_uri_targets(0);

    let failed = Rc::new(Cell::new(false));
    let released = Rc::new(Cell::new(false));
    let icon = pixbuf(icon);
    let mut ids = vec![
        // Before GTK looks for an icon of its own, which it reads from the
        // theme: when that cannot be read, it aborts the whole app.
        window.connect_drag_begin(move |_, context| context.drag_set_icon_pixbuf(&icon, 0, 0)),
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
        let released = Rc::clone(&released);
        move |window, _| {
            disconnect_handlers(window);
            if !released.replace(true) {
                release_button(window.upcast_ref());
            }
            let (x, y) = pointer(window).unwrap_or_default();
            let result = if failed.get() { "Cancel" } else { "Dropped" };
            on_end(result.to_string(), x, y);
        }
    }));
    HANDLERS.set(ids);

    let button = gdk::ffi::GDK_BUTTON_PRIMARY;
    let context =
        window.drag_begin_with_coordinates(&targets, gdk::DragAction::COPY, button, None, -1, -1);
    let Some(context) = context else {
        disconnect_handlers(window);
        return Err("GTK did not start the drag".into());
    };
    // Not only when the drag ends: GTK does not hear of that when a Wayland
    // window's files are dropped on an X11 program, as most DAWs are.
    let window = window.downgrade();
    context.connect_drop_performed(move |_, _| {
        if let Some(window) = window.upgrade().filter(|_| !released.replace(true)) {
            release_button(window.upcast_ref());
        }
    });
    Ok(())
}

/// From pixels, because the system's image loaders may not work.
fn pixbuf(image: &tauri::image::Image) -> gdk_pixbuf::Pixbuf {
    let (width, height) = (image.width() as i32, image.height() as i32);
    gdk_pixbuf::Pixbuf::from_bytes(
        &glib::Bytes::from(image.rgba()),
        gdk_pixbuf::Colorspace::Rgb,
        true,
        8,
        width,
        height,
        width * 4,
    )
}

thread_local! {
    /// Whether the last press on the page came from a mouse or the like.
    static PRESSED_BY_MOUSE: Cell<bool> = const { Cell::new(false) };
}

/// Notes which kind of device each press on the page comes from, for
/// [`button_held`]. Call once, on the main thread.
pub fn watch_presses(window: &gtk::ApplicationWindow) {
    let Some(page) = web_view(window.upcast_ref()) else {
        return;
    };
    page.connect_event(|_, event| {
        match event.event_type() {
            gdk::EventType::ButtonPress => {
                let source = event.source_device().map(|d| d.source());
                PRESSED_BY_MOUSE.set(matches!(
                    source,
                    Some(
                        gdk::InputSource::Mouse
                            | gdk::InputSource::Touchpad
                            | gdk::InputSource::Trackpoint
                    )
                ));
            }
            gdk::EventType::TouchBegin => PRESSED_BY_MOUSE.set(false),
            _ => {}
        }
        glib::Propagation::Proceed
    });
}

/// Whether the primary button is down. The seat's pointer only knows about
/// mouse buttons (on Wayland a pen or finger is not on it), so the answer is
/// yes unless the press is known to come from a mouse.
pub fn button_held(window: &gtk::ApplicationWindow) -> bool {
    if !PRESSED_BY_MOUSE.get() {
        return true;
    }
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
