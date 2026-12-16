//! The window's minimize, maximize and close buttons, for desktops that leave them to the
//! app, such as GNOME on Wayland. macOS and other Linux desktops draw their own.

use super::icons;
use gpui::*;
use gpui_component::{ActiveTheme as _, h_flex};

/// The end of the title bar the buttons sit at: the desktop's settings say which go where.
#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Right,
}

/// The buttons for one end of the title bar, or `None` if there are none to draw there.
pub fn window_controls(side: Side, window: &Window, cx: &App) -> Option<AnyElement> {
    if !matches!(window.window_decorations(), Decorations::Client { .. }) {
        return None;
    }
    let layout = cx.button_layout().unwrap_or(WindowButtonLayout {
        left: [None; MAX_BUTTONS_PER_SIDE],
        right: [Some(WindowButton::Minimize), Some(WindowButton::Maximize), Some(WindowButton::Close)],
    });
    let supported = window.window_controls();
    let buttons: Vec<_> = if side == Side::Left { layout.left } else { layout.right }
        .into_iter()
        .flatten()
        .filter(|b| match b {
            WindowButton::Minimize => supported.minimize,
            WindowButton::Maximize => supported.maximize,
            WindowButton::Close => true,
        })
        .map(|b| button(b, window.is_maximized(), cx))
        .collect();
    (!buttons.is_empty()).then(|| h_flex().flex_none().gap_1().children(buttons).into_any_element())
}

fn button(button: WindowButton, maximized: bool, cx: &App) -> impl IntoElement {
    let p = super::palette(cx);
    let (id, icon) = match button {
        WindowButton::Minimize => ("window-minimize", icons::WINDOW_MINIMIZE),
        WindowButton::Maximize if maximized => ("window-maximize", icons::WINDOW_RESTORE),
        WindowButton::Maximize => ("window-maximize", icons::WINDOW_MAXIMIZE),
        WindowButton::Close => ("window-close", icons::WINDOW_CLOSE),
    };
    let close = button == WindowButton::Close;
    let danger = cx.theme().danger;
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(28.))
        .justify_center()
        .rounded_md()
        .hover(|s| s.bg(if close { danger.opacity(0.25) } else { p.hover }))
        .child(icons::icon(icon, p.fg, px(14.)))
        // Not a drag of the title bar underneath.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |_, window, _| match button {
            WindowButton::Minimize => window.minimize_window(),
            WindowButton::Maximize => window.zoom_window(),
            WindowButton::Close => window.remove_window(),
        })
}
