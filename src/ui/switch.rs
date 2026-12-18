//! Segmented switches whose raised block glides to the chosen option, like Claude's.
//!
//! The block is drawn under the options at the chosen one's place, measured after each layout.
//! When the choice changes it slides there over [`GLIDE`] instead of jumping.

use super::motion::{Ease, Tween, mix};
use super::*;
use gpui::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const GLIDE: Duration = Duration::from_millis(150);

/// An option's left edge (relative to the first option) and width.
type Span = (Pixels, Pixels);

#[derive(Default)]
struct Slide {
    /// Each option's span from the last layout.
    spans: Vec<Span>,
    selected: Option<usize>,
    /// Where the block set off from, while it glides.
    from: Option<(Span, Tween)>,
}

impl Slide {
    /// Where the block is at `now`: on its way from `from`, or on the selected option.
    fn at(&mut self, now: Instant) -> Option<Span> {
        let target = self.spans.get(self.selected?).copied()?;
        let Some((from, glide)) = self.from else {
            return Some(target);
        };
        if glide.done(now) {
            self.from = None;
            return Some(target);
        }
        let e = glide.at(now);
        Some((mix(from.0, target.0, e), mix(from.1, target.1, e)))
    }
}

static SLIDES: LazyLock<Mutex<HashMap<(EntityId, &'static str), Slide>>> =
    LazyLock::new(Default::default);

/// One option of a [`sliding`] switch.
pub struct Choice {
    pub id: &'static str,
    pub label: &'static str,
    /// Shown before the label; an option may be an icon alone (`label: ""`).
    pub icon: Option<&'static str>,
    pub enabled: bool,
    pub tip: SharedString,
    pub on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
}

/// A one-of-several switch. `owner` and `key` name it, so each window's copy glides on its own.
pub fn sliding(
    owner: EntityId,
    key: &'static str,
    selected: usize,
    choices: Vec<Choice>,
    cx: &App,
) -> Div {
    let p = palette(cx);
    let now = super::motion::now(cx);
    let (block, gliding) = {
        let mut map = SLIDES.lock().unwrap();
        let s = map.entry((owner, key)).or_default();
        if s.selected != Some(selected) {
            // Set off from wherever the block is now (mid-glide too), unless it was never drawn.
            s.from = s
                .at(now)
                .map(|span| (span, Tween::new(now, GLIDE, Ease::Out)));
            s.selected = Some(selected);
        }
        (s.at(now), s.from.is_some())
    };

    let mut track = track(cx).relative();
    if let Some((x, w)) = block {
        track = track.child(
            div()
                .debug_selector(move || format!("switch-block:{key}"))
                .absolute()
                .top(px(2.))
                .bottom(px(2.))
                .left(px(2.) + x)
                .w(w)
                .rounded_md()
                .bg(p.track_selected)
                .shadow_xs(),
        );
    }
    let skip = block.is_some() as usize;
    for (i, c) in choices.into_iter().enumerate() {
        let chosen = i == selected;
        // Until the first layout is measured there is no block: raise the option itself.
        let seg = segment_base(
            c.id,
            c.label,
            c.icon,
            chosen,
            c.enabled,
            c.tip,
            chosen && block.is_none(),
            cx,
        );
        track = track.child(if c.enabled {
            seg.on_click(c.on_click)
        } else {
            seg
        });
    }
    track.on_children_prepainted(move |bounds, window, _| {
        let options = &bounds[skip.min(bounds.len())..];
        let Some(first) = options.first() else { return };
        let spans: Vec<Span> = options
            .iter()
            .map(|b| (b.origin.x - first.origin.x, b.size.width))
            .collect();
        let mut map = SLIDES.lock().unwrap();
        let s = map.entry((owner, key)).or_default();
        let moved = s.spans != spans;
        s.spans = spans;
        if moved || gliding {
            window.request_animation_frame();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn the_block_glides_from_where_it_was_to_the_new_choice() {
        let start = Instant::now();
        let mut s = Slide {
            spans: vec![(px(0.), px(80.)), (px(84.), px(140.))],
            selected: Some(1),
            from: Some(((px(0.), px(80.)), Tween::new(start, GLIDE, Ease::Out))),
        };
        let (x, w) = s.at(start + GLIDE / 2).unwrap();
        assert!(
            x > px(0.) && x < px(84.),
            "halfway it is between the two options: {x:?}"
        );
        assert!(
            w > px(80.) && w < px(140.),
            "and its width is between theirs: {w:?}"
        );
        assert_eq!(
            s.at(start + GLIDE),
            Some((px(84.), px(140.))),
            "it ends on the new choice"
        );
        assert!(s.from.is_none(), "and stops gliding");
    }

    #[::core::prelude::v1::test]
    fn a_block_never_drawn_appears_in_place() {
        let mut s = Slide {
            spans: vec![],
            selected: Some(0),
            from: None,
        };
        assert_eq!(
            s.at(Instant::now()),
            None,
            "nothing to draw before the first layout"
        );
        s.spans = vec![(px(0.), px(80.))];
        assert_eq!(s.at(Instant::now()), Some((px(0.), px(80.))));
    }
}
