//! The noise level popover: a five-step slider from Off to Max, with what each step hides
//! and how much of this change that is.

use super::app::ReviewApp;
use super::motion::{self, Ease, Tween, mix};
use super::sidebar::Sidebar;
use super::*;
use crate::classify::{self, Category, Level};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the knob takes to glide to a step.
const GLIDE: Duration = Duration::from_millis(160);
const TRACK_HEIGHT: f32 = 32.;
/// Taller than the track, so it covers the fill's end and the track's rounded ends.
const KNOB: f32 = 40.;
const WIDTH: f32 = 300.;

pub struct NoisePopover {
    app: WeakEntity<ReviewApp>,
    sidebar: WeakEntity<Sidebar>,
    focus: FocusHandle,
    /// The track's bounds from the last layout, to turn a pointer into a step.
    track: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// While the knob is held: where it is, in steps (0.0 to 4.0).
    held: Option<f32>,
    /// Where the knob is drawn, in steps, and where it set off from while gliding.
    drawn: f32,
    glide: Option<(f32, Tween)>,
    /// Keys go to the popover from its first frame on.
    focused: bool,
}

impl NoisePopover {
    pub fn new(
        app: WeakEntity<ReviewApp>,
        sidebar: WeakEntity<Sidebar>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let drawn = app
            .upgrade()
            .map(|a| a.read(cx).noise.index() as f32)
            .unwrap_or(0.);
        Self {
            app,
            sidebar,
            focus,
            track: Rc::new(Cell::new(None)),
            held: None,
            drawn,
            glide: None,
            focused: false,
        }
    }

    fn level(&self, cx: &App) -> Level {
        self.app
            .upgrade()
            .map(|a| a.read(cx).noise)
            .unwrap_or_default()
    }

    fn set(&mut self, level: Level, cx: &mut Context<Self>) {
        let _ = self.app.update(cx, |app, cx| app.set_noise(level, cx));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        let _ = self.sidebar.update(cx, |s, cx| s.close_noise_popover(cx));
    }

    /// The pointer's place along the track, in steps.
    fn steps_at(&self, x: Pixels) -> Option<f32> {
        let b = self.track.get()?;
        let pad = px(TRACK_HEIGHT / 2.);
        let span = (b.size.width - pad * 2.).max(px(1.));
        Some((((x - b.origin.x - pad) / span) * 4.).clamp(0., 4.))
    }

    fn press(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Some(at) = self.steps_at(x) {
            self.held = Some(at);
            self.set(Level::from_index(at.round() as usize), cx);
        }
    }

    fn drag(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if self.held.is_none() {
            return;
        }
        if let Some(at) = self.steps_at(x) {
            self.held = Some(at);
            self.set(Level::from_index(at.round() as usize), cx);
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(at) = self.held.take() {
            // Glide the last bit to the step it snapped to.
            self.glide = Some((at, Tween::new(motion::now(cx), GLIDE, Ease::Out)));
            self.drawn = at;
            cx.notify();
        }
    }

    /// Where to draw the knob now, in steps: under the pointer while held, else gliding to `target`.
    fn knob_at(&mut self, target: f32, now: Instant) -> (f32, bool) {
        if let Some(at) = self.held {
            self.drawn = at;
            return (at, false);
        }
        if self.glide.is_none() && self.drawn != target {
            self.glide = Some((self.drawn, Tween::new(now, GLIDE, Ease::Out)));
        }
        let Some((from, glide)) = self.glide else {
            return (target, false);
        };
        if glide.done(now) {
            self.glide = None;
            self.drawn = target;
            return (target, false);
        }
        self.drawn = mix(from, target, glide.at(now));
        (self.drawn, true)
    }
}

/// How much `level` hides in this change: files listed, files in all, changed lines hidden.
pub fn stats(app: &ReviewApp, level: Level) -> (usize, usize, usize) {
    let Some(d) = app.diff() else {
        return (0, 0, 0);
    };
    let (mut listed, mut lines) = (0, 0);
    for f in &d.files {
        let may = super::code_view::may_hide_as_noise(f, app);
        let changed =
            |l: &&crate::diff_model::DiffLine| l.kind != crate::diff_model::LineKind::Context;
        if may && f.class.category.hidden_from().is_some_and(|l| l <= level) {
            lines += f
                .diff
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(changed)
                .count();
            continue;
        }
        listed += 1;
        if f.class.category == Category::Core || may {
            for (h, reasons) in f.diff.hunks.iter().zip(&f.class.reasons) {
                for run in classify::fold_runs(&h.lines, reasons, classify::MIN_FOLD, level) {
                    lines += h.lines[run.start..run.end].iter().filter(changed).count();
                }
            }
        }
    }
    (listed, d.files.len(), lines)
}

/// 1234567 → "1,234,567".
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl Render for NoisePopover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        // Blue like the reference slider: the theme's accent is near white in dark mode.
        let blue = cx.theme().blue;
        if !self.focused {
            self.focused = true;
            self.focus.focus(window, cx);
        }
        let level = self.level(cx);
        let (listed, total, lines) = self
            .app
            .upgrade()
            .map(|a| stats(a.read(cx), level))
            .unwrap_or_default();
        let subtitle = if level == Level::Off || (listed == total && lines == 0) {
            format!(
                "All {total} file{} shown",
                if total == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "{listed} of {total} files · {} line{} hidden",
                thousands(lines),
                if lines == 1 { "" } else { "s" }
            )
        };
        let (knob, moving) = self.knob_at(level.index() as f32, motion::now(cx));
        if moving {
            window.request_animation_frame();
        }

        // Knob and dots sit on the same scale: `pad` in from each end, four steps between.
        let width = px(WIDTH - 32.);
        let pad = px(TRACK_HEIGHT / 2.);
        let x_of = |steps: f32| pad + (width - pad * 2.) * (steps / 4.);
        let track_cell = self.track.clone();
        let mut track = div()
            .id("noise-track")
            .relative()
            .w(width)
            .h(px(TRACK_HEIGHT))
            .rounded_full()
            .bg(p.track)
            .cursor_pointer()
            // The fill ends under the knob's middle, hidden by it.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(x_of(knob))
                    .rounded_full()
                    .bg(blue),
            )
            .child(
                canvas(
                    move |bounds, _, _| track_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        for i in 0..Level::ALL.len() {
            let on = (i as f32) <= knob;
            track = track.child(
                div()
                    .debug_selector(move || format!("noise-step-{i}"))
                    .absolute()
                    .top(px(TRACK_HEIGHT / 2. - 3.))
                    .left(x_of(i as f32) - px(3.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(if on {
                        hsla(0., 0., 1., 0.55)
                    } else {
                        p.muted.opacity(0.6)
                    }),
            );
        }
        track = track.child(
            div()
                .debug_selector(|| "noise-knob".into())
                .absolute()
                .top(px((TRACK_HEIGHT - KNOB) / 2.))
                .left(x_of(knob) - px(KNOB / 2.))
                .size(px(KNOB))
                .rounded_full()
                .bg(white())
                .shadow_md(),
        );

        let is_default = level == Level::default();
        v_flex()
            .id("noise-popover")
            .debug_selector(|| "noise-popover".into())
            .track_focus(&self.focus)
            .w(px(WIDTH))
            .p_4()
            .gap_3()
            .items_center()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(p.border)
            .rounded_xl()
            .shadow_lg()
            // Clicks on the popover stop here, not on the file header under it.
            .occlude()
            .on_mouse_down_out(cx.listener(|s, _, _, cx| s.close(cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, window, cx| s.focus.focus(window, cx)),
            )
            .on_action(cx.listener(|s, _: &Dismiss, _, cx| s.close(cx)))
            .on_key_down(cx.listener(move |s, ev: &KeyDownEvent, _, cx| {
                let i = s.level(cx).index();
                match ev.keystroke.key.as_str() {
                    "left" => s.set(Level::from_index(i.saturating_sub(1)), cx),
                    "right" => s.set(Level::from_index(i + 1), cx),
                    "escape" | "enter" => s.close(cx),
                    _ => {}
                }
            }))
            .on_mouse_move(cx.listener(|s, ev: &MouseMoveEvent, _, cx| s.drag(ev.position.x, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|s, _, _, cx| s.release(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|s, _, _, cx| s.release(cx)))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .child(div().pt(px(3.)).child(super::icons::icon(
                        if level == Level::Off {
                            super::icons::NOISE
                        } else {
                            super::icons::SIGNAL
                        },
                        p.muted,
                        px(18.),
                    )))
                    .child(
                        v_flex()
                            .items_center()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(TITLE_SIZE)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(blue)
                                    .child(level.name()),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "noise-stats".into())
                                    .text_size(UI_SIZE)
                                    .text_color(p.muted)
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .id("noise-reset")
                            .debug_selector(|| "noise-reset".into())
                            .pt(px(3.))
                            .rounded_sm()
                            .when(!is_default, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)))
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new("Reset to default")
                                    .build(window, cx)
                            })
                            .child(super::icons::icon(
                                super::icons::RESET,
                                if is_default {
                                    p.muted.opacity(0.35)
                                } else {
                                    p.muted
                                },
                                px(18.),
                            ))
                            .on_click(cx.listener(|s, _, _, cx| s.set(Level::default(), cx))),
                    ),
            )
            .child(track.on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, ev: &MouseDownEvent, _, cx| s.press(ev.position.x, cx)),
            ))
            // As tall as the longest description, so the card keeps its size from step to step.
            .child(
                div()
                    .w_full()
                    .h(px(3. * 18.))
                    .text_center()
                    .text_size(UI_SIZE)
                    .line_height(px(18.))
                    .text_color(p.muted)
                    .child(level.about()),
            )
    }
}
