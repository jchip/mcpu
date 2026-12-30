//! The window: a sidebar with tabs and the config picker, and the selected tab's view.

mod activity;
mod configs;
mod editor;
mod fence;
mod nav;
mod servers;
mod settings;
mod tools;

use rune::{Color, Cx, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, icon, row, text};
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{Button, ButtonMetrics, ButtonVariant, Callout, ControlSize, Kit, TextArea, TextAreaMetrics, TextInput};

use crate::state::{Copied, State, TABS, Tab};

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
                .child(text(title).font(TextStyle::new(18.0, 600.0).lh(24.0)).color(k.c.text_base))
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
        main = main.child(error_callout(s, &k, "Action failed", notice).on_close(|s: &mut State| s.notice = None).build(&k).key("notice"));
    }
    if let Some(login) = &s.unrevoked {
        main = main.child(
            Callout::warning()
                .title(format!("Logged out of {login}, but not revoked"))
                .description("The server did not revoke this login, so it may still be valid. Remove mcpu from your account's connected apps to end it.")
                .on_close(|s: &mut State| s.unrevoked = None)
                .build(&k)
                .key("unrevoked"),
        );
    }
    let main = main.child(body);
    row().key("root").w_full().h_full().fill(k.c.page).child(nav::sidebar(s, &k, cx.titlebar_inset())).child(main)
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

/// A hint that can be selected and copied: paths, statuses and messages, not labels.
pub(crate) fn note(k: &Kit, s: impl Into<String>) -> El {
    hint(k, s).selectable(true)
}

/// How long a pressed Copy button says "Copied".
const COPIED_SECS: f64 = 1.5;

/// A small button that copies `value` to the clipboard, then says "Copied" for a moment.
pub(crate) fn copy_button(s: &State, k: &Kit, key: &str, value: &str) -> El {
    let copied = s.is_copied(key, value);
    let size = k.metrics.button.unwrap_or_else(|| ButtonMetrics::kit(k)).get(ControlSize::Small).icon;
    let check = k.glyph.check;
    let (key, value) = (key.to_owned(), value.to_owned());
    Button::new(if copied { "Copied" } else { "Copy" })
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        // An invisible copy of the wider "Copied" look under the shown one keeps the width.
        .label_with(move |font, ink| {
            let look = |on: bool, ink: Color| {
                let r = row().gap(4.0).items_center();
                let r = if on { r.child(icon(check, size).color(ink)) } else { r };
                r.child(text(if on { "Copied" } else { "Copy" }).font(font).color(ink))
            };
            col().items_center().child(look(copied, ink)).child(look(true, Color::TRANSPARENT).h(0.0))
        })
        .on_press({
            let key = key.clone();
            move |s: &mut State, tx: &mut Tx| {
                tx.copy(value.clone());
                let until = tx.clock() + COPIED_SECS;
                s.copied = Some(Copied { key: key.clone(), value: value.clone(), until });
                tx.wake_at(until);
            }
        })
        .build(k)
        .key(key)
}

pub(crate) fn mono(k: &Kit, s: impl Into<String>) -> El {
    text(s.into()).font(k.ty.mono).color(k.c.text_base).selectable(true).wrap()
}

/// A raised surface for one item: white on the gray page.
pub(crate) fn card(k: &Kit) -> El {
    k.elevate(col().w_full().padding(14.0).gap(10.0).radius(k.radius.lg).fill(k.c.bg_base), &k.elevation.raised)
}

/// The fill of a selected list or nav item: a light tint of the accent.
pub(crate) fn selected_fill(k: &Kit) -> Color {
    k.c.bg_accent.alpha(if k.dark { 0.22 } else { 0.14 })
}

/// A small solid accent button: the one action a card wants you to take.
pub(crate) fn primary(k: &Kit, label: &str) -> Button {
    let (fill, ink) = (k.c.bg_accent, Color::WHITE);
    Button::new(label.to_owned()).variant(ButtonVariant::Contrast).control_size(ControlSize::Small).skin_with(move |s| s.fill(fill).ink(ink).icon(ink))
}

/// A callout for something that failed to load.
pub(crate) fn load_error(s: &State, k: &Kit, title: impl Into<String>, err: &str) -> El {
    error_callout(s, k, title, err).build(k)
}

/// A danger callout whose message can be selected, with a Copy button.
pub(crate) fn error_callout(s: &State, k: &Kit, title: impl Into<String>, err: &str) -> Callout {
    Callout::danger()
        .title(title.into())
        .child(text(err.to_owned()).key("description").font(k.ty.ui).color(k.c.text_base).wrap().w_full().selectable(true))
        .trailing(copy_button(s, k, "copy", err))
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

/// A monospace, multi-line box for JSON, with syntax colors.
pub(crate) fn json_area(k: &Kit, edit: &TextEdit, label: &str, rows: usize, lens: impl for<'a> Fn(&'a mut State) -> Option<&'a mut TextEdit> + 'static) -> El {
    let mut mono_kit = k.clone();
    mono_kit.metrics.text_area = Some(TextAreaMetrics { style: k.ty.mono, ..TextAreaMetrics::kit(k) });
    let spans = Highlighter::builtin().shared_spans(Some("json"), &edit.text, &SyntaxTheme::from_kit(k), 0);
    TextArea::new(edit).label(label.to_owned()).rows(rows).width(None).return_inserts_newline(true).spans(spans.to_vec()).on_edit_opt(lens).build(&mono_kit)
}

/// A small toggle button for filters and enum choices. The chosen one is accent tinted.
pub(crate) fn choice(k: &Kit, label: &str, on: bool) -> Button {
    let b = Button::new(label.to_owned()).variant(ButtonVariant::Outline).control_size(ControlSize::Small).pressed(on);
    if !on {
        return b;
    }
    let (fill, ink, ring) = (selected_fill(k), k.c.text_accent, k.c.bg_accent.alpha(0.5));
    b.skin_with(move |s| s.fill(fill).ink(ink).icon(ink).ring(Some((1.0, ring))).shadows(vec![]))
}

#[cfg(test)]
mod tests;
