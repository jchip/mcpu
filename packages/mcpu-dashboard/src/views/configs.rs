//! The sidebar config picker: targets grouped by kind, plus "add by path".

use rune::{Color, El, FileDialogOptions, ScrollSpec, TextCase, Tx, col, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput, glyphs};

use super::hint;
use crate::state::State;
use crate::targets::{ConfigEntry, Kind};

/// Each group's kind, settings key and title.
const GROUPS: [(Kind, &str, &str); 3] = [(Kind::User, "user", "User"), (Kind::Project, "projects", "Projects"), (Kind::File, "files", "Files")];

pub fn picker(s: &State, k: &Kit) -> El {
    let mut list = col()
        .key("configs")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .pb(8.0)
        .gap(2.0)
        .role("listbox")
        .label("Config")
        .scroll(ScrollSpec { stick_bottom: false });
    for (kind, key, title) in GROUPS {
        let entries: Vec<(usize, &ConfigEntry)> = s.configs.iter().enumerate().filter(|(_, e)| e.target.kind() == kind).collect();
        if entries.is_empty() {
            continue;
        }
        let open = !s.settings.collapsed_groups.contains(key);
        list = list.child(group_header(k, key, title, entries.len(), open));
        if open {
            for (i, entry) in entries {
                list = list.child(config_row(s, k, i, entry));
            }
        }
    }
    if s.scanning {
        list = list.child(hint(k, "Scanning folders…").px(10.0).pt(6.0));
    }
    col()
        .key("config-section")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(text("Config").font(k.ty.small_medium).color(k.c.text_muted).text_case(TextCase::Uppercase).px(18.0).pt(14.0).pb(6.0))
        .child(list)
}

/// A group's header: a chevron, its title and how many configs it holds. Press to collapse.
fn group_header(k: &Kit, key: &'static str, title: &str, count: usize, open: bool) -> El {
    let c = &k.c;
    row()
        .key(format!("group-{key}"))
        .role("button")
        .label(format!("{title}, {count}"))
        .expanded(open)
        .focusable(true)
        .w_full()
        .h(28.0)
        .mt(6.0)
        .pl(6.0)
        .pr(10.0)
        .gap(4.0)
        .radius(k.radius.md)
        .items_center()
        .hover_fill(c.hover)
        .on_press(move |s: &mut State| s.toggle_group(key))
        .child(icon(if open { &glyphs::CHEVRON_DOWN } else { &glyphs::CHEVRON_RIGHT }, 16.0).color(c.icon_muted))
        .child(text(title.to_owned()).font(k.ty.small_medium).color(c.text_base).grow(1.0))
        .child(text(count.to_string()).font(k.ty.small_medium).color(c.text_muted).px(7.0).radius(8.0).fill(c.layer_03).key(format!("group-count-{key}")))
}

/// One config target. The selected one is a raised card with a check: the config the views show.
fn config_row(s: &State, k: &Kit, i: usize, e: &ConfigEntry) -> El {
    let c = &k.c;
    let selected = s.is_active(e);
    let files = match e.sources.len() {
        0 => "no files".to_owned(),
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    let location = e.target.location(&s.paths);
    let mark = if selected { icon(&glyphs::CHECK_SMALL, 16.0).color(c.icon_accent) } else { col().w(16.0).h(16.0) };
    row()
        .key(format!("config-{i}"))
        .role("option")
        .label(format!("{} {location}", e.target.name()))
        .checked(selected)
        .focusable(true)
        .w_full()
        .pl(6.0)
        .pr(10.0)
        .py(6.0)
        .gap(4.0)
        .radius(k.radius.md)
        .fill(if selected { c.bg_base } else { Color::TRANSPARENT })
        .border(1.0, if selected { c.border_strong } else { Color::TRANSPARENT })
        .hover_fill(if selected { c.bg_base } else { c.hover })
        .on_press(move |s: &mut State| s.select_config(i))
        .child(mark)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(6.0)
                        .child(text(e.target.name()).font(if selected { k.ty.ui_medium } else { k.ty.ui }).color(c.text_base).grow(1.0).shrink().truncate())
                        .child(text(files).font(k.ty.small).color(c.text_faint)),
                )
                .child(text(location).font(k.ty.small).color(c.text_muted).truncate()),
        )
}

/// The path input and buttons under the picker.
pub fn add_controls(s: &State, k: &Kit) -> El {
    let input = TextInput::new(&s.add_edit)
        .label("Add config path")
        .placeholder("Add folder or file…")
        .width(None)
        .on_edit(|s: &mut State| &mut s.add_edit)
        .on_submit(|s: &mut State, _: &mut Tx| s.add_typed_path())
        .build(k)
        .key("add-path")
        .grow(1.0)
        .min_w(0.0);
    let mut out = col()
        .key("add")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .fill(k.c.layer_02)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_base)
        .child(text("Add config").font(k.ty.small_medium).color(k.c.text_muted).text_case(TextCase::Uppercase).px(6.0))
        .child(row().w_full().gap(6.0).items_center().child(input).child(
            Button::new("Add")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| s.add_typed_path())
                .build(k)
                .key("add-submit"),
        ));
    if let Some(err) = &s.add_error {
        out = out.child(text(err.clone()).font(k.ty.small).color(k.c.danger.fg).w_full().wrap().selectable(true).key("add-error"));
    }
    out.child(
        row()
            .w_full()
            .gap(6.0)
            .child(
                Button::new("Browse…")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|_: &mut State, tx: &mut Tx| {
                        // macOS lets one dialog pick a project folder or a config file.
                        let options = FileDialogOptions { title: "Add mcpu config".into(), allow_directories: true, ..Default::default() };
                        tx.open_file(options, |s: &mut State, r, _| match r {
                            Ok(Some(path)) => {
                                s.add_path(&path);
                            }
                            Ok(None) => {}
                            Err(e) => s.add_error = Some(e.to_string()),
                        });
                    })
                    .build(k)
                    .key("browse")
                    .grow(1.0),
            )
            .child(
                Button::new("Refresh")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.refresh())
                    .build(k)
                    .key("refresh")
                    .grow(1.0),
            ),
    )
}
