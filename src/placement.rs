//! Initial window geometry. Wayland delegates global positioning to the compositor.

use gtk::{gdk, glib, prelude::*};
use std::ffi::{c_ulong, c_void};

// GTK sizes the window inside its decoration shadows. On the reference desktop
// these dimensions produce a 1001 × 900 X11 surface.
const WIDTH: i32 = 973;
const HEIGHT: i32 = 871;

#[link(name = "X11")]
extern "C" {
    fn XMoveWindow(display: *mut c_void, window: c_ulong, x: i32, y: i32) -> i32;
    fn XFlush(display: *mut c_void) -> i32;
}

extern "C" {
    fn gdk_x11_display_get_xdisplay(display: *mut gdk::ffi::GdkDisplay) -> *mut c_void;
    fn gdk_x11_surface_get_xid(surface: *mut gdk::ffi::GdkSurface) -> c_ulong;
    fn gdk_x11_monitor_get_workarea(
        monitor: *mut gdk::ffi::GdkMonitor,
        area: *mut gdk::ffi::GdkRectangle,
    );
}

pub(crate) fn apply(window: &gtk::ApplicationWindow) {
    window.set_default_size(WIDTH, HEIGHT);
    let placed = std::cell::Cell::new(false);
    window.connect_map(move |window| {
        if placed.replace(true) {
            return;
        }
        let window = window.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(window) = window.upgrade() {
                place(&window);
            }
        });
    });
}

fn place(window: &gtk::ApplicationWindow) {
    let Some(surface) = window.surface() else {
        return;
    };
    let display = surface.display();
    let Some(monitor) = display.monitor_at_surface(&surface) else {
        return;
    };
    let geometry = monitor.geometry();
    let x11 = display.type_().name() == "GdkX11Display";

    let usable = if x11 {
        let mut area = gdk::ffi::GdkRectangle {
            x: geometry.x(),
            y: geometry.y(),
            width: geometry.width(),
            height: geometry.height(),
        };
        // The X11 monitor belongs to the same GDK display.
        unsafe { gdk_x11_monitor_get_workarea(monitor.as_ptr(), &mut area) };
        gdk::Rectangle::new(area.x, area.y, area.width, area.height)
    } else {
        geometry
    };
    let frame_width = (surface.width() - window.width()).max(0);
    let frame_height = (surface.height() - window.height()).max(0);
    let width = WIDTH.min((usable.width() - frame_width).max(1));
    let height = HEIGHT.min((usable.height() - frame_height).max(1));
    if (width, height) != (WIDTH, HEIGHT) {
        window.set_default_size(width, height);
    }
    if !x11 {
        return;
    }

    let x = (geometry.x() + geometry.width() * 270 / 1920).clamp(
        usable.x(),
        usable.x() + (usable.width() - width - frame_width).max(0),
    );
    let y = (geometry.y() + geometry.height() * 140 / 1200).clamp(
        usable.y(),
        usable.y() + (usable.height() - height - frame_height).max(0),
    );
    let scale = surface.scale_factor();
    unsafe {
        let native = gdk_x11_display_get_xdisplay(display.as_ptr());
        XMoveWindow(
            native,
            gdk_x11_surface_get_xid(surface.as_ptr()),
            x * scale,
            y * scale,
        );
        XFlush(native);
    }
}
