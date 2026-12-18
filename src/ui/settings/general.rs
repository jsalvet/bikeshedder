//! The theme and the code font. Changes go to `settings.toml`.

use super::{note, reset_button, setting};
use crate::settings::{self, CODE_SIZE, CODE_SIZES, Choice as _, Theme};
use crate::ui::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::select::{
    SearchableVec, Select, SelectEvent, SelectGroup, SelectItem, SelectState,
};
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};

const STEP: f32 = 0.5;

/// A font to choose; `None` is the app's own choice.
#[derive(Clone)]
struct Font {
    family: Option<String>,
    title: SharedString,
    /// What a search finds it by.
    search: String,
}

impl Font {
    fn new(family: String) -> Self {
        Self {
            title: family.clone().into(),
            search: family.to_lowercase(),
            family: Some(family),
        }
    }

    /// `listed` are the other fonts. If the default is one of them, a search for its name is for
    /// that one.
    fn default(listed: &[String], cx: &App) -> Self {
        let name = default_code_font(cx);
        let title = name
            .as_ref()
            .map_or("Default".to_string(), |f| format!("Default ({f})"));
        let is_listed = name.is_some_and(|n| listed.iter().any(|f| *f == n.as_ref()));
        let search = if is_listed {
            "default".into()
        } else {
            title.to_lowercase()
        };
        Self {
            family: None,
            title: title.into(),
            search,
        }
    }
}

impl SelectItem for Font {
    type Value = Option<String>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    /// Each in itself.
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .when_some(self.family.clone(), |d, f| d.font_family(f))
            .child(self.title())
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }

    fn matches(&self, query: &str) -> bool {
        self.search.contains(&query.to_lowercase())
    }
}

type FontList = SearchableVec<SelectGroup<Font>>;

pub struct General {
    fonts: Entity<SelectState<FontList>>,
    error: Option<SharedString>,
    _fonts: (Subscription, Task<()>),
}

impl General {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let only_default = SearchableVec::new(vec![
            SelectGroup::new("Monospaced").item(Font::default(&[], cx)),
        ]);
        let fonts = cx.new(|cx| SelectState::new(only_default, None, window, cx).searchable(true));
        let sub = cx.subscribe(
            &fonts,
            |s, _, SelectEvent::Confirm(font): &SelectEvent<FontList>, cx| {
                let font = font.clone().flatten();
                s.change(|cx| settings::set_code_font(font.as_deref(), cx), cx);
            },
        );
        // In the background: it measures every installed font.
        let ts = cx.text_system().clone();
        let found = cx
            .background_executor()
            .spawn(async move { code_fonts(&ts) });
        let list = fonts.clone();
        let task = cx.spawn_in(window, async move |_, cx| {
            let (monospaced, others) = found.await;
            let _ = list.update_in(cx, |list, window, cx| {
                let default = Font::default(&monospaced, cx);
                let groups = vec![
                    SelectGroup::new("Monospaced")
                        .item(default)
                        .items(monospaced.into_iter().map(Font::new)),
                    SelectGroup::new("Other fonts").items(others.into_iter().map(Font::new)),
                ];
                list.set_items(SearchableVec::new(groups), window, cx);
                list.set_selected_value(&settings::get(cx).code_font.clone(), window, cx);
            });
        });
        Self {
            fonts,
            error: None,
            _fonts: (sub, task),
        }
    }

    fn change(
        &mut self,
        change: impl FnOnce(&mut App) -> anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.error = change(cx).err().map(|e| format!("{e:#}").into());
        cx.notify();
    }
}

/// The installed font families that have letters: those where all are as wide, and the others.
fn code_fonts(ts: &TextSystem) -> (Vec<String>, Vec<String>) {
    // These have symbols for letters. D050000L is the free Dingbats on Linux; the last three are
    // Windows' own icons.
    const SYMBOLS: &[&str] = &[
        "D050000L",
        "dings",
        "Dingbats",
        "Ornaments",
        "Symbol",
        "Emoji",
        "Braille",
        "LastResort",
        "Marlett",
        "MDL2 Assets",
        "Fluent Icons",
    ];
    let widths = |family: &str| {
        let id = ts.resolve_font(&font(family.to_string()));
        let width = |c| ts.advance(id, px(100.), c).ok().map(|s| s.width);
        Some([width('i')?, width('m')?, width('W')?])
    };
    let (mut monospaced, mut others) = (vec![], vec![]);
    // Those with a dot are the system's own.
    for family in ts
        .all_font_names()
        .into_iter()
        .filter(|f| !f.starts_with('.') && !SYMBOLS.iter().any(|s| f.contains(s)))
    {
        match widths(&family) {
            Some([i, m, w]) if (i - m).abs() < px(0.1) && (i - w).abs() < px(0.1) => {
                monospaced.push(family)
            }
            Some(_) => others.push(family),
            None => {}
        }
    }
    (monospaced, others)
}

impl Render for General {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let set = settings::get(cx).clone();
        let choice =
            |id, label, theme: Theme, tip: &'static str, cx: &mut Context<Self>| switch::Choice {
                id,
                label,
                icon: None,
                enabled: true,
                tip: tip.into(),
                on_click: Box::new(cx.listener(move |s, _, _, cx| {
                    s.change(|cx| settings::set_theme(theme, cx), cx)
                })),
            };
        let choices = vec![
            choice(
                "theme-system",
                "System",
                Theme::System,
                "Light or dark, as the system is",
                cx,
            ),
            choice("theme-light", "Light", Theme::Light, "Always light", cx),
            choice("theme-dark", "Dark", Theme::Dark, "Always dark", cx),
        ];
        let theme = switch::sliding(cx.entity_id(), "theme", set.theme.index(), choices, cx);
        let theme_reset = (set.theme != Theme::default()).then(|| {
            reset_button("theme-reset", cx).on_click(cx.listener(|s, _, _, cx| {
                s.change(|cx| settings::set_theme(Theme::default(), cx), cx)
            }))
        });

        let missing = set.code_font.as_ref().filter(|f| !font_installed(f, cx));
        let fonts = div()
            .w(px(220.))
            .debug_selector(|| "code-font".into())
            .child(
                Select::new(&self.fonts)
                    .small()
                    .placeholder(missing.cloned().unwrap_or_else(|| "Default".into()))
                    .search_placeholder("Search fonts")
                    .menu_width(px(280.))
                    .icon(Icon::empty().path(icons::CHEVRON_DOWN)),
            );
        let font_reset = set.code_font.is_some().then(|| {
            reset_button("font-reset", cx).on_click(cx.listener(|s, _, window, cx| {
                s.fonts
                    .update(cx, |f, cx| f.set_selected_value(&None, window, cx));
                s.change(|cx| settings::set_code_font(None, cx), cx);
            }))
        });

        let step = |id: &'static str, label: &'static str, by: f32, cx: &mut Context<Self>| {
            action_button(id, label)
                .debug_selector(move || id.into())
                .outline()
                .on_click(cx.listener(move |s, _, _, cx| {
                    let size = (settings::get(cx).code_size + by)
                        .clamp(*CODE_SIZES.start(), *CODE_SIZES.end());
                    s.change(|cx| settings::set_code_size(size, cx), cx);
                }))
        };
        let size = h_flex()
            .gap_2()
            .child(step("size-smaller", "−", -STEP, cx))
            .child(
                div()
                    .w(px(32.))
                    .text_center()
                    .child(set.code_size.to_string()),
            )
            .child(step("size-larger", "+", STEP, cx));
        let size_reset =
            (set.code_size != CODE_SIZE).then(|| {
                reset_button("size-reset", cx).on_click(cx.listener(|s, _, _, cx| {
                    s.change(|cx| settings::set_code_size(CODE_SIZE, cx), cx)
                }))
            });

        let error = self
            .error
            .clone()
            .or_else(|| settings::problems(cx).map(Into::into));
        v_flex()
            .gap_4()
            .children(error.map(|e| note(e, true, &p)))
            .child(setting("Theme", "Light, dark, or as the system is.", theme, theme_reset, cx))
            .child(
                v_flex()
                    .gap_1()
                    .child(setting("Code font", "The fonts installed on this computer. Code lines up only in monospaced ones.", fonts, font_reset, cx))
                    .children(missing.map(|f| div().debug_selector(|| "font-missing".into()).text_size(LABEL_SIZE).text_color(p.warn).child(format!("“{f}” is not installed.")))),
            )
            .child(setting("Code size", "In pixels. The lines are spaced to match.", size, size_reset, cx))
    }
}
