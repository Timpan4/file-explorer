//! The text preview: monospace text inset from the dock. Long lines wrap by default;
//! a chip switches to one line per row with horizontal scrolling.

use super::{Inspector, LIMITS};
use crate::format;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, prelude::FluentBuilder as _,
};

impl Inspector {
    pub(super) fn render_text_preview(
        &self,
        text: &SharedString,
        truncated: bool,
        line_count: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let wrap = self.wrap_text;
        let toolbar = div().flex().flex_none().justify_end().px_3().py_1().child(
            Button::new("inspector-wrap")
                .debug_selector(|| "inspector-wrap".into())
                .xsmall()
                .outline()
                .tab_stop(false)
                .label("Wrap")
                .selected(wrap)
                .toggled(wrap)
                .tooltip(if wrap {
                    "Scroll long lines instead of wrapping"
                } else {
                    "Wrap long lines"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.wrap_text = !this.wrap_text;
                    cx.notify();
                })),
        );
        // `overflow_*scrollbar` makes this element the scroll content and moves its
        // size onto a wrapper. Scrolling only vertically holds the content to the
        // frame's width, so wrapped lines break inside it.
        let content = div()
            .id("inspector-text")
            .debug_selector(|| "inspector-text".into())
            .flex()
            .flex_col()
            .size_full()
            .rounded(theme.radius)
            .bg(theme.secondary)
            .font_family(theme.mono_font_family.clone())
            .text_xs()
            .text_color(theme.foreground);
        let lines = div().p_2().child(text.clone());
        let scroll = if wrap {
            content
                .whitespace_normal()
                .child(lines.w_full())
                .overflow_y_scrollbar()
                .into_any_element()
        } else {
            // The padding keeps a gutter after the longest line once scrolled.
            content
                .items_start()
                .whitespace_nowrap()
                .child(lines.flex_none())
                .overflow_scrollbar()
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(toolbar)
            .child(
                // The frame insets the scroll area from the dock edges.
                div()
                    .debug_selector(|| "inspector-text-frame".into())
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pb_2()
                    .child(scroll),
            )
            .when(truncated, |el| {
                el.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Showing the first {} · {line_count} {}",
                            format::size(LIMITS.max_text_bytes as u64),
                            if line_count == 1 { "line" } else { "lines" }
                        )),
                )
            })
            .into_any_element()
    }
}
