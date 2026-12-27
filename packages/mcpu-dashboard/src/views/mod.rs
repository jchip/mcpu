//! The window: a sidebar with tabs and the config picker, and the selected tab's view.

mod activity;
mod configs;
mod fence;
mod servers;
mod settings;
mod tools;

use rune::{Color, Cx, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, Kit, TextInput};

use crate::state::{State, TABS, Tab};

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = Kit::neutral(cx.system_dark());
    let body = match s.tab {
        Tab::Servers => servers::view(s, &k),
        Tab::Tools => tools::view(s, &k),
        Tab::Activity => activity::view(s, &k),
        Tab::Settings => settings::view(s, &k),
    };
    let title = TABS.iter().find(|(t, _)| *t == s.tab).map_or("", |(_, name)| name);
    let mut main = col()
        .key("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .padding(20.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(text(title).font(k.ty.body_medium).color(k.c.text_base))
                .child(
                    text(match &s.active {
                        Some(e) => format!("{} · {}", e.target.name(), e.target.location(&s.paths)),
                        None => "No config selected".to_owned(),
                    })
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .shrink()
                    .truncate()
                    .key("active"),
                ),
        );
    if let Some(notice) = &s.notice {
        main = main.child(
            Callout::danger()
                .title("Action failed")
                .description(notice.clone())
                .on_close(|s: &mut State| s.notice = None)
                .build(&k)
                .key("notice"),
        );
    }
    let main = main.child(body);
    row().key("root").w_full().h_full().fill(k.c.bg_base).child(sidebar(s, &k)).child(main)
}

fn sidebar(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let mut nav = col().key("nav").gap(2.0).role("tablist").label("Views");
    for (tab, name) in TABS {
        let selected = s.tab == tab;
        nav = nav.child(
            row()
                .key(format!("tab-{tab:?}").to_lowercase())
                .role("tab")
                .label(name)
                .checked(selected)
                .focusable(true)
                .w_full()
                .h(30.0)
                .px(10.0)
                .radius(k.radius.md)
                .items_center()
                .fill(if selected { c.layer_03 } else { Color::TRANSPARENT })
                .hover_fill(if selected { c.layer_03 } else { c.hover })
                .on_press(move |s: &mut State| s.show_tab(tab))
                .child(text(name).font(if selected { k.ty.ui_medium } else { k.ty.ui }).color(if selected { c.text_base } else { c.text_muted })),
        );
    }

    col()
        .key("sidebar")
        .w(260.0)
        .h_full()
        .padding(12.0)
        .gap(16.0)
        .fill(c.layer_01)
        .border(1.0, c.border_muted)
        .child(text("mcpu").font(k.ty.body_medium).color(c.text_base).px(10.0).pt(6.0))
        .child(nav)
        .child(text("CONFIG").font(k.ty.small_medium).color(c.text_faint).px(10.0))
        .child(configs::picker(s, k))
        .child(configs::add_controls(s, k))
}

/// A scrolling column that fills the rest of the main pane.
pub(crate) fn scroll_body(key: &str) -> El {
    col().key(key.to_owned()).w_full().grow(1.0).min_h(0.0).gap(12.0).scroll(ScrollSpec { stick_bottom: false })
}

pub(crate) fn muted(k: &Kit, s: impl Into<String>) -> El {
    text(s.into()).font(k.ty.ui).color(k.c.text_muted)
}

pub(crate) fn hint(k: &Kit, s: impl Into<String>) -> El {
    text(s.into()).font(k.ty.small).color(k.c.text_faint).wrap()
}

pub(crate) fn mono(k: &Kit, s: impl Into<String>) -> El {
    text(s.into()).font(k.ty.mono).color(k.c.text_base).selectable(true).wrap()
}

/// A bordered surface for one item.
pub(crate) fn card(k: &Kit) -> El {
    col().w_full().padding(14.0).gap(8.0).radius(k.radius.lg).fill(k.c.layer_01).border(1.0, k.c.border_muted)
}

/// A callout for something that failed to load.
pub(crate) fn load_error(k: &Kit, title: impl Into<String>, err: &str) -> El {
    Callout::danger().title(title.into()).description(err.to_owned()).build(k)
}

/// A search field. Its clear button and Escape empty it.
pub(crate) fn search_box(k: &Kit, key: &str, placeholder: &str, edit: &TextEdit, field: fn(&mut State) -> &mut TextEdit) -> El {
    let mut input = TextInput::new(edit)
        .label(placeholder.to_owned())
        .placeholder(placeholder.to_owned())
        .leading_icon(k.glyph.search)
        .on_edit(field)
        .on_key_preview(move |s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            let clear = ev.key == Key::Escape && !field(s).text.is_empty();
            if clear {
                *field(s) = TextEdit::default();
            }
            clear
        });
    if !edit.text.is_empty() {
        input = input.clear_button().clear_button_label("Clear search").on_action(move |s: &mut State, _: &mut Tx| *field(s) = TextEdit::default());
    }
    input.build(k).key(key.to_owned())
}

/// A small toggle button for filters and enum choices.
pub(crate) fn choice(label: &str, on: bool) -> Button {
    Button::new(label.to_owned())
        .variant(if on { ButtonVariant::Contrast } else { ButtonVariant::Outline })
        .control_size(ControlSize::Small)
        .pressed(on)
}

#[cfg(test)]
mod tests;
