//! Settings: the active config's files, the mcpu program, and the folders scanned for projects.

use rune::{El, FileDialogOptions, Tx, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Switch, TextInput};

use super::{card, hint, mono, muted, note, scroll_body};
use crate::scan;
use crate::settings::DEFAULT_TIMEOUT_SECS;
use crate::state::State;

pub fn view(s: &State, k: &Kit) -> El {
    scroll_body("settings-view").child(active(s, k)).child(mcpu(s, k)).child(timeout(s, k)).child(login_shell_env(s, k)).child(auto_refresh(s, k)).child(scan_folders(s, k)).child(hint(
        k,
        match &s.settings_path {
            Some(p) => format!("Settings are saved in {}.", s.paths.tilde(p)),
            None => "Settings are not saved.".to_owned(),
        },
    ))
}

fn active(s: &State, k: &Kit) -> El {
    let mut c = card(k).key("active-config").child(text("Active config").font(k.ty.ui_medium).color(k.c.text_base));
    let Some(e) = &s.active else {
        return c.child(muted(k, "None. Pick one in the sidebar."));
    };
    c = c.child(muted(k, format!("{} · {}", e.target.name(), e.target.location(&s.paths))).selectable(true));
    if e.sources.is_empty() {
        return c.child(hint(k, "No config files found."));
    }
    c = c.child(hint(k, "FILES, HIGHEST PRIORITY FIRST"));
    for f in &e.sources {
        c = c.child(mono(k, s.paths.tilde(f)));
    }
    c
}

fn mcpu(s: &State, k: &Kit) -> El {
    let status = match &s.mcpu {
        Some(p) => format!("Using {}", s.paths.tilde(p)),
        None => "Not found. Tool browsing needs the mcpu CLI.".to_owned(),
    };
    let input = TextInput::new(&s.mcpu_edit)
        .label("mcpu command")
        .placeholder("mcpu (from PATH)")
        .width(None)
        .on_edit(|s: &mut State| &mut s.mcpu_edit)
        .on_submit(|s: &mut State, _: &mut Tx| s.save_mcpu())
        .build(k)
        .key("mcpu-input")
        .grow(1.0)
        .min_w(0.0);
    let save = Button::new("Save").variant(ButtonVariant::Outline).control_size(ControlSize::Small).on_press(|s: &mut State| s.save_mcpu()).build(k).key("mcpu-save");
    card(k)
        .key("mcpu")
        .child(text("mcpu command").font(k.ty.ui_medium).color(k.c.text_base))
        .child(hint(k, "The tool browser runs this program. Leave empty to use mcpu from PATH."))
        .child(row().w_full().gap(8.0).items_center().child(input).child(save))
        .child(note(k, status).key("mcpu-status"))
}

fn timeout(s: &State, k: &Kit) -> El {
    let input = TextInput::new(&s.timeout_edit)
        .label("Tool timeout")
        .placeholder(DEFAULT_TIMEOUT_SECS.to_string())
        .width(None)
        .on_edit(|s: &mut State| &mut s.timeout_edit)
        .on_submit(|s: &mut State, _: &mut Tx| s.save_timeout())
        .build(k)
        .key("timeout-input")
        .grow(1.0)
        .min_w(0.0);
    let save = Button::new("Save").variant(ButtonVariant::Outline).control_size(ControlSize::Small).on_press(|s: &mut State| s.save_timeout()).build(k).key("timeout-save");
    let status = match &s.timeout_error {
        Some(e) => note(k, e.clone()).color(k.c.danger.fg),
        None => hint(k, format!("Using {} s.", s.settings.tool_timeout())),
    };
    card(k)
        .key("timeout")
        .child(text("Tool timeout (seconds)").font(k.ty.ui_medium).color(k.c.text_base))
        .child(hint(k, format!("Tool listing and calls stop after this long. mcpu and the servers it started are stopped too. Leave empty for {DEFAULT_TIMEOUT_SECS} s.")))
        .child(row().w_full().gap(8.0).items_center().child(input).child(save))
        .child(status.key("timeout-status"))
}

fn login_shell_env(s: &State, k: &Kit) -> El {
    let switch = Switch::new(s.settings.login_shell_env())
        .standard()
        .label("Give mcpu your login shell's environment")
        .on_toggle(|s: &mut State| s.set_login_shell_env(!s.settings.login_shell_env()))
        .build(k)
        .key("login-shell-env");
    card(k).key("login-shell-env-card").child(switch).child(hint(
        k,
        "Apps opened from Spotlight or Finder miss your shell's settings, such as NODE_EXTRA_CA_CERTS for Node. When on, the dashboard reads them once with $SHELL -lic and passes them to mcpu.",
    ))
}

fn auto_refresh(s: &State, k: &Kit) -> El {
    let switch = Switch::new(s.settings.auto_refresh())
        .standard()
        .label("Refresh logins automatically")
        .on_toggle(|s: &mut State| s.set_auto_refresh_default(!s.settings.auto_refresh()))
        .build(k)
        .key("auto-refresh-default");
    card(k)
        .key("auto-refresh")
        .child(switch)
        .child(hint(k, "Refreshes a login within 5 minutes of expiry while the dashboard runs. A server's own switch on the Servers view overrides this."))
}

fn scan_folders(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let mut out = card(k).key("scan-folders").child(text("Scan folders").font(k.ty.ui_medium).color(c.text_base)).child(hint(
        k,
        format!(
            "Projects are folders holding .config/mcpu/config.json or config.local.json. The scan goes {} levels deep and skips node_modules, .git, target, dist and hidden folders other than .config.",
            scan::DEPTH
        ),
    ));
    if s.settings.scan_folders.is_empty() {
        out = out.child(muted(k, "No scan folders."));
    }
    for (i, folder) in s.settings.scan_folders.iter().enumerate() {
        out = out.child(
            row()
                .key(format!("scan-folder-{i}"))
                .w_full()
                .items_center()
                .gap(8.0)
                .child(mono(k, s.paths.tilde(folder)).grow(1.0).shrink())
                .child(
                    Button::new("Remove")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.remove_scan_folder(i))
                        .build(k)
                        .key(format!("scan-remove-{i}")),
                ),
        );
    }
    let input = TextInput::new(&s.scan_edit)
        .label("Scan folder")
        .placeholder("~/work")
        .width(None)
        .on_edit(|s: &mut State| &mut s.scan_edit)
        .on_submit(|s: &mut State, _: &mut Tx| s.add_typed_scan_folder())
        .build(k)
        .key("scan-input")
        .grow(1.0)
        .min_w(0.0);
    out = out.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(input)
            .child(
                Button::new("Add")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.add_typed_scan_folder())
                    .build(k)
                    .key("scan-add"),
            )
            .child(
                Button::new("Browse…")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|_: &mut State, tx: &mut Tx| {
                        let options = FileDialogOptions { title: "Add scan folder".into(), ..Default::default() };
                        tx.open_folder(options, |s: &mut State, r, _| {
                            if let Ok(Some(path)) = r {
                                s.add_scan_folder(path);
                            }
                        });
                    })
                    .build(k)
                    .key("scan-browse"),
            ),
    );
    let status = match &s.scan {
        _ if s.scanning => "Scanning…".to_owned(),
        None => String::new(),
        Some(r) => {
            let found = format!("Found {} project{}.", r.projects.len(), if r.projects.len() == 1 { "" } else { "s" });
            if r.truncated { format!("{found} Stopped early after {} folders.", scan::MAX_DIRS) } else { found }
        }
    };
    out.child(note(k, status).key("scan-status"))
}
