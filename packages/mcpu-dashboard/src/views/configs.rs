//! The sidebar config picker: targets grouped by kind, plus "add by path".

use rune::{Color, El, FileDialogOptions, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};

use super::hint;
use crate::state::State;
use crate::targets::{ConfigEntry, Kind};

const GROUPS: [(Kind, &str); 3] = [(Kind::User, "USER"), (Kind::Project, "PROJECTS"), (Kind::File, "FILES")];

pub fn picker(s: &State, k: &Kit) -> El {
    let mut list = col()
        .key("configs")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .role("listbox")
        .label("Config")
        .scroll(ScrollSpec { stick_bottom: false });
    for (kind, title) in GROUPS {
        let entries: Vec<(usize, &ConfigEntry)> = s.configs.iter().enumerate().filter(|(_, e)| e.target.kind() == kind).collect();
        if entries.is_empty() {
            continue;
        }
        list = list.child(text(title).font(k.ty.small_medium).color(k.c.text_faint).px(10.0).pt(8.0).pb(2.0));
        for (i, entry) in entries {
            list = list.child(config_row(s, k, i, entry));
        }
    }
    if s.scanning {
        list = list.child(hint(k, "Scanning folders…").px(10.0).pt(6.0));
    }
    list
}

fn config_row(s: &State, k: &Kit, i: usize, e: &ConfigEntry) -> El {
    let c = &k.c;
    let selected = s.is_active(e);
    let files = match e.sources.len() {
        0 => "no files".to_owned(),
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    let location = e.target.location(&s.paths);
    col()
        .key(format!("config-{i}"))
        .role("option")
        .label(format!("{} {location}", e.target.name()))
        .checked(selected)
        .focusable(true)
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(if selected { c.layer_03 } else { Color::TRANSPARENT })
        .hover_fill(if selected { c.layer_03 } else { c.hover })
        .on_press(move |s: &mut State| s.select_config(i))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .child(text(e.target.name()).font(if selected { k.ty.ui_medium } else { k.ty.ui }).color(c.text_base).grow(1.0).shrink().truncate())
                .child(text(files).font(k.ty.small).color(c.text_faint)),
        )
        .child(text(location).font(k.ty.small).color(c.text_muted).truncate())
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
    let mut out = col().key("add").w_full().gap(6.0).child(
        row().w_full().gap(6.0).items_center().child(input).child(
            Button::new("Add")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| s.add_typed_path())
                .build(k)
                .key("add-submit"),
        ),
    );
    if let Some(err) = &s.add_error {
        out = out.child(text(err.clone()).font(k.ty.small).color(k.c.danger.fg).w_full().wrap().key("add-error"));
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
                    .key("browse"),
            )
            .child(
                Button::new("Refresh")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| {
                        s.refresh_daemons();
                        s.rescan();
                    })
                    .build(k)
                    .key("refresh"),
            ),
    )
}
