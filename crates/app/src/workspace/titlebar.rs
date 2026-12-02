//! The window's own title bar. The window asks for client-side decorations, so
//! the top row of the sidebar, the tab strips and the inspector dock is the
//! title bar: its empty space moves the window, and the minimize, maximize and
//! close controls end it. Resizing, the frame and its corners come from the
//! component layer's window border, which `Root` draws around the workspace.
//!
//! Wayland ignores `WindowControlArea`, so the regions here move, zoom and close
//! the window themselves. A server-decorated window gets none of it.

use crate::glass::Glass;
use crate::panel::BAR_HEIGHT;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme, window_corner_radii,
};
use gpui_kit::{
    AnyElement, App, Corners, Decorations, ElementId, Global, InteractiveElement as _, IntoElement,
    MouseButton, MouseMoveEvent, ParentElement, Pixels, RenderOnce,
    StatefulInteractiveElement as _, Styled as _, Window, WindowControlArea, div,
    prelude::FluentBuilder as _, px,
};
use std::rc::Rc;

/// Decorations an offscreen render draws as, in place of the ones a live window
/// negotiates with the compositor. The headless test window always reports
/// server-side decorations.
#[derive(Clone, Copy, Debug)]
pub struct SimulatedDecorations(pub Decorations);

impl Global for SimulatedDecorations {}

fn decorations(window: &Window, cx: &App) -> Decorations {
    cx.try_global::<SimulatedDecorations>()
        .map_or_else(|| window.window_decorations(), |simulated| simulated.0)
}

/// Whether the window draws its own title bar controls.
pub(crate) fn client_decorated(window: &Window, cx: &App) -> bool {
    matches!(decorations(window, cx), Decorations::Client { .. })
}

/// Rounds the corners of a client-decorated window with the theme's large
/// radius. The theme's window radius is 0, which leaves the frame square, and
/// no bundled theme sets `window.radius`, so a light/dark switch keeps this.
pub fn round_window_corners(cx: &mut App) {
    Theme::update(cx, |theme| theme.window_radius = theme.radius_lg);
}

/// Width of the window border's frame line (`BORDER_SIZE` in the component
/// layer's `window_border.rs`), which sits between the window corner and the
/// workspace.
const FRAME_LINE: Pixels = px(1.0);

/// Radii of the workspace's own corners: the window's, less the frame line, so
/// fills that touch a corner follow the frame. Zero when the window is maximized,
/// tiled or server-decorated.
pub(crate) fn workspace_corners(window: &Window, cx: &App) -> Corners<Pixels> {
    window_corner_radii(window, cx).map(|radius| (*radius - FRAME_LINE).max(px(0.0)))
}

/// Empty title bar space. Dragging it moves the window, a double click maximizes
/// or restores it, and a right click opens the compositor's window menu.
#[derive(IntoElement)]
pub(crate) struct DragRegion {
    id: ElementId,
    children: Vec<AnyElement>,
}

impl DragRegion {
    pub(crate) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            children: Vec::new(),
        }
    }
}

impl ParentElement for DragRegion {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for DragRegion {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let region = div()
            .id(self.id.clone())
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .children(self.children);
        if !client_decorated(window, cx) {
            return region;
        }
        // The move starts on the first motion with the button held, not on the
        // press, so the compositor's grab does not swallow a double click.
        let armed = window.use_keyed_state(self.id, cx, |_, _| false);
        let disarm = |armed: &gpui_kit::Entity<bool>, cx: &mut App| {
            armed.update(cx, |armed, _| *armed = false);
        };
        region
            .when(cfg!(target_os = "windows"), |region| {
                region.window_control_area(WindowControlArea::Drag)
            })
            .on_mouse_down(MouseButton::Left, {
                let armed = armed.clone();
                move |_, window, cx| {
                    let take = !window.default_prevented();
                    armed.update(cx, |armed, _| *armed = take);
                }
            })
            .on_mouse_up(MouseButton::Left, {
                let armed = armed.clone();
                move |_, _, cx| disarm(&armed, cx)
            })
            .on_mouse_down_out({
                let armed = armed.clone();
                move |_, _, cx| disarm(&armed, cx)
            })
            .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                let start = event.pressed_button == Some(MouseButton::Left) && *armed.read(cx);
                disarm(&armed, cx);
                if start {
                    cx.stop_active_drag(window);
                    window.start_window_move();
                }
            })
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    window.zoom_window();
                }
            })
            .on_mouse_down(MouseButton::Right, |event, window, _| {
                window.show_window_menu(event.position)
            })
    }
}

#[derive(Clone, Copy)]
enum Control {
    Minimize,
    Maximize,
    Restore,
    Close,
}

impl Control {
    fn id(self) -> &'static str {
        match self {
            Self::Minimize => "window-minimize",
            Self::Maximize => "window-maximize",
            Self::Restore => "window-restore",
            Self::Close => "window-close",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize",
            Self::Maximize => "Maximize",
            Self::Restore => "Restore",
            Self::Close => "Close",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Minimize => IconName::WindowMinimize,
            Self::Maximize => IconName::WindowMaximize,
            Self::Restore => IconName::WindowRestore,
            Self::Close => IconName::WindowClose,
        }
    }

    fn area(self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::Maximize | Self::Restore => WindowControlArea::Max,
            Self::Close => WindowControlArea::Close,
        }
    }

    fn run(self, close: &CloseHandler, window: &mut Window, cx: &mut App) {
        match self {
            Self::Minimize => window.minimize_window(),
            Self::Maximize | Self::Restore => window.zoom_window(),
            Self::Close => close(window, cx),
        }
    }
}

type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Minimize, maximize or restore, and close, at the right end of the title bar.
/// Renders nothing on a server-decorated window, whose frame has its own.
#[derive(IntoElement)]
pub(crate) struct WindowControls {
    close: CloseHandler,
}

impl WindowControls {
    /// `close` runs for the close control. It must apply the same checks as the
    /// platform's close request, which this control bypasses.
    pub(crate) fn new(close: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            close: Rc::new(close),
        }
    }
}

impl RenderOnce for WindowControls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !client_decorated(window, cx) {
            return div().into_any_element();
        }
        let supported = window.window_controls();
        let corner = workspace_corners(window, cx).top_right;
        let glass = Glass::of(cx);
        let theme = cx.theme();
        let rest = theme.muted_foreground;
        let ink = theme.foreground;
        let danger = (theme.danger, theme.danger_foreground);
        let controls = [
            supported.minimize.then_some(Control::Minimize),
            supported.maximize.then_some(if window.is_maximized() {
                Control::Restore
            } else {
                Control::Maximize
            }),
            Some(Control::Close),
        ];
        div()
            .id("window-controls")
            .debug_selector(|| "window-controls".into())
            .flex()
            .flex_none()
            .h_full()
            .children(controls.into_iter().flatten().map(|control| {
                let close_handler = self.close.clone();
                let close = matches!(control, Control::Close);
                div()
                    .id(control.id())
                    .debug_selector(|| control.id().into())
                    .aria_label(control.label())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .w(px(BAR_HEIGHT))
                    .h_full()
                    .text_color(rest)
                    .when(close, |el| el.rounded_tr(corner))
                    .map(|el| {
                        if close {
                            el.hover(|style| style.bg(danger.0.opacity(0.9)).text_color(danger.1))
                        } else {
                            el.hover(|style| style.bg(glass.hover).text_color(ink))
                        }
                    })
                    .when(cfg!(target_os = "windows"), |el| {
                        el.window_control_area(control.area())
                    })
                    .when(!cfg!(target_os = "windows"), |el| {
                        // The press must not arm a window move or focus a panel.
                        el.on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            control.run(&close_handler, window, cx);
                        })
                    })
                    .child(Icon::new(control.icon()).small())
            }))
            .into_any_element()
    }
}
