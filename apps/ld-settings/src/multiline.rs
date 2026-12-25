//! Let cpui route wheel and touchpad events to the innermost scroll area.
//! A fixed-height textarea alone only knows how to scroll to its caret.
use cpui::{Response, Ui};

pub(super) fn multiline(
    ui: &mut Ui<'_>,
    value: &mut String,
    visible: u32,
    placeholder: &str,
) -> Response {
    let theme = ui.theme();
    let line = (theme.font_size * 1.5).round().max(1.0);
    let height = theme.control_height + line * (visible - 1) as f32;
    let before =
        (!ui.input().text.is_empty() || !ui.input().keys.is_empty()).then(|| value.clone());
    let explicit = value.bytes().filter(|b| *b == b'\n').count() as u32 + 1;
    let ((field, rows), area) = ui
        .scroll()
        .w_fill()
        .h(height)
        .bordered()
        .rounded_md()
        .children_with_response(|ui| {
            // The layout engine knows the wrapped height, including CJK and
            // proportional fonts. Measure with the editor's own inset. Keep
            // this sizing text out of the visible and spoken field contents.
            ui.stack().w_fill().children(|ui| {
                let measured = ui
                    .column()
                    .w_fill()
                    .px(theme.spacing * 1.25)
                    .children(|ui| {
                        ui.text(value.as_str())
                            .w_fill()
                            .line_height(line)
                            .text_color(theme.foreground.alpha(0.0))
                            .aria_value("")
                            .response()
                            .rect()
                            .h
                    });
                let rows = visible.max(explicit).max((measured / line).round() as u32);
                let field = ui
                    .textarea(value)
                    .w_fill()
                    .multiline(rows)
                    .placeholder(placeholder)
                    .response();
                (field, rows)
            })
        });
    if field.changed() {
        if before
            .as_ref()
            .is_some_and(|old| value.len() > old.len() && value.starts_with(old.as_str()))
        {
            ui.scroll_to_end(&area);
        }
        ui.request_repaint();
    }
    if rows > visible {
        let label = if ui.scroll_offset(&area) <= 0.5 {
            "已到顶部 ↓"
        } else if ui.is_scrolled_to_end(&area) {
            "已到底部 ↑"
        } else {
            "↑ 可上下滚动 ↓"
        };
        ui.text(label).text_sm().muted();
    }
    area
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme};
    #[derive(Default)]
    struct Panel {
        body: String,
        single: String,
        offset: f32,
        page: f32,
        end: bool,
        rows: u32,
        edge: (usize, usize, usize),
    }
    impl App for Panel {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (_, page) = ui.scroll().fill().children_with_response(|ui| {
                ui.column().w_fill().px(16).children(|ui| {
                    let r = ui.text_input(&mut self.single).response().rect();
                    let field = multiline(ui, &mut self.body, self.rows, "内容");
                    let height = ui.theme().control_height
                        + (ui.theme().font_size * 1.5).round() * (self.rows - 1) as f32;
                    self.edge = (
                        (r.x + r.w - 5.0) as usize,
                        (r.y + r.h + 10.0) as usize,
                        (r.y + r.h + height - 10.0) as usize,
                    );
                    self.offset = ui.scroll_offset(&field);
                    self.end = ui.is_scrolled_to_end(&field);
                    for i in 0..25 {
                        ui.text(format_args!("行 {i}"));
                    }
                });
            });
            self.page = ui.scroll_offset(&page);
        }
    }

    #[test]
    fn nested_wheel_moves_only_the_hovered_editor_and_reaches_both_ends() {
        for (rows, text) in [
            (3, "变体一\n".repeat(30)),
            (10, "一段没有显式换行的长文本".repeat(80)),
        ] {
            let mut screen = Offscreen::new(410.0, 420.0, 1.0).unwrap();
            let mut theme = Theme::light();
            theme.motion = 0.0;
            let mut ctx = Context::new(theme);
            let mut panel = Panel {
                rows,
                body: text.clone(),
                ..Default::default()
            };
            for _ in 0..4 {
                ctx.frame(&mut screen, &mut panel);
            }
            let tick = |ctx: &mut Context, panel: &mut Panel, y: f32, delta: f32| {
                ctx.input.pointer = Some((120.0, y));
                ctx.input.scroll = delta;
                ctx.frame(&mut screen, &mut *panel);
                ctx.frame(&mut screen, panel);
                let (x, top, bottom) = panel.edge;
                let snap = screen.snapshot();
                let px = |y: usize| snap.pixels[y * snap.width as usize + x] & 0xff;
                (px(top), px(bottom))
            };
            let mut tick = tick;
            let at_top = tick(&mut ctx, &mut panel, 65.0, 0.0);
            assert!(at_top.0 < at_top.1, "top thumb {at_top:?}");
            ctx.input.scroll_notches = true;
            tick(&mut ctx, &mut panel, 65.0, 48.0);
            assert!(
                panel.offset > 0.0 && !panel.end,
                "rows={rows} offset={} page={} end={}",
                panel.offset,
                panel.page,
                panel.end
            );
            assert_eq!(panel.page, 0.0);
            let at_bottom = tick(&mut ctx, &mut panel, 65.0, 8000.0);
            assert!(at_bottom.0 > at_bottom.1, "bottom thumb {at_bottom:?}");
            eprintln!(
                "rows={rows} end_offset={} thumb_top_bottom={at_top:?}->{at_bottom:?}",
                panel.offset
            );
            assert!(panel.end);
            assert!(panel.offset > 100.0);
            ctx.input.pressed = true;
            ctx.input.down = true;
            tick(&mut ctx, &mut panel, 65.0, 0.0);
            ctx.input.down = false;
            ctx.input.released = true;
            tick(&mut ctx, &mut panel, 65.0, 0.0);
            tick(&mut ctx, &mut panel, 65.0, -8000.0);
            assert!(panel.offset < 0.5);
            assert!(!panel.end);
            tick(&mut ctx, &mut panel, 15.0, 36.0);
            assert!(panel.page > 0.0);
            assert_eq!(panel.offset, 0.0);
            assert_eq!(panel.body, text);
            assert!(panel.single.is_empty());
        }
    }
}
