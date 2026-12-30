//! Lines the close, minimise and zoom buttons up with the app's own header.
use objc2_app_kit::{NSView, NSWindowButton};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

/// Centre the window buttons in a header of this height. Call on the main thread.
pub fn centre_buttons(window: &Window, header: f32) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: winit's handle points at its live NSView, and the event loop
    // that calls this runs on the main thread.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        return;
    };
    let buttons = [
        NSWindowButton::NSWindowCloseButton,
        NSWindowButton::NSWindowMiniaturizeButton,
        NSWindowButton::NSWindowZoomButton,
    ];
    let height = f64::from(header);
    for (i, kind) in buttons.into_iter().enumerate() {
        let Some(button) = window.standardWindowButton(kind) else {
            return;
        };
        // SAFETY: plain superview lookups on the main thread.
        let bar = unsafe { button.superview() };
        let container = bar.as_ref().and_then(|v| unsafe { v.superview() });
        if i == 0
            && let Some(container) = container
        {
            let mut frame = container.frame();
            frame.origin.y = window.frame().size.height - height;
            frame.size.height = height;
            unsafe { container.setFrame(frame) };
        }
        let mut origin = button.frame().origin;
        origin.x = 20. + 23. * i as f64;
        origin.y = (height - button.frame().size.height) / 2.;
        unsafe { button.setFrameOrigin(origin) };
    }
}
