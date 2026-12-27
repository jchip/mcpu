//! The server editor: add or edit one config entry, as a form or as JSON.

use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Switch, TextArea, TextInput};

use super::{card, choice, hint, json_area, load_error, scroll_body};
use crate::editor::{AUTH_METHODS, Editor, KINDS, Kind, OAuthFields};
use crate::state::State;

fn ed(s: &mut State) -> Option<&mut Editor> {
    s.editor.as_mut()
}

fn small(label: &str, variant: ButtonVariant) -> Button {
    Button::new(label.to_owned()).variant(variant).control_size(ControlSize::Small)
}

/// A label above a control.
fn labeled(k: &Kit, label: &str, control: El) -> El {
    col().w_full().gap(4.0).child(text(label.to_owned()).font(k.ty.small_medium).color(k.c.text_faint)).child(control)
}

fn input(
    k: &Kit,
    key: &str,
    label: &str,
    placeholder: &str,
    edit: &TextEdit,
    lens: impl for<'a> Fn(&'a mut State) -> Option<&'a mut TextEdit> + 'static,
) -> El {
    TextInput::new(edit).label(label.to_owned()).placeholder(placeholder.to_owned()).width(None).on_edit_opt(lens).build(k).key(key.to_owned()).w_full()
}

pub fn view(s: &State, e: &Editor, k: &Kit) -> El {
    let title = match &e.original {
        None => "Add server".to_owned(),
        Some(name) => format!("Edit {name}"),
    };
    let head = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(text(title).font(k.ty.body_medium).color(k.c.text_base))
        .child(el().grow(1.0))
        .child(Switch::new(s.reveal).standard().label("Show secrets").on_toggle(|s: &mut State| s.toggle_reveal()).build(k).key("editor-reveal").mr(6.0))
        .child(choice(k, "Form", !e.raw).on_press(|s: &mut State| toggle(s, false)).build(k).key("editor-form"))
        .child(choice(k, "JSON", e.raw).on_press(|s: &mut State| toggle(s, true)).build(k).key("editor-json"));
    let mut c = card(k).key("editor").gap(14.0).child(head).child(file_choice(s, e, k));
    c = c.child(labeled(k, "Name", input(k, "editor-name", "Name", "github", &e.name, |s| ed(s).map(|e| &mut e.name))));
    if e.original.as_ref().is_some_and(|o| *o != e.name.text) {
        c = c.child(hint(k, "Logins are saved by server name. Log in again after a rename.").key("editor-rename-note"));
    }
    if e.raw {
        let note = "The entry as the file holds it. Values show in plain text.";
        c = c.child(labeled(k, "Entry (JSON)", col().w_full().gap(4.0).child(hint(k, note)).child(json_area(k, &e.json, "Entry (JSON)", 14, |s| ed(s).map(|e| &mut e.json)).key("editor-json-text"))));
    } else {
        c = c.child(form(e, k));
    }
    if let Some(err) = &e.error {
        c = c.child(load_error(s, k, "Check this entry", err).key("editor-error"));
    }
    let actions = row()
        .gap(8.0)
        .child(small("Save", ButtonVariant::Submit).on_press(|s: &mut State| s.save_editor()).build(k).key("editor-save"))
        .child(small("Cancel", ButtonVariant::Ghost).on_press(|s: &mut State| s.editor = None).build(k).key("editor-cancel"));
    scroll_body("servers").child(c.child(actions))
}

fn toggle(s: &mut State, raw: bool) {
    if let Some(e) = ed(s)
        && e.raw != raw
    {
        e.toggle_raw();
    }
}

/// Where the entry is saved. Adding offers the active config's files.
fn file_choice(s: &State, e: &Editor, k: &Kit) -> El {
    if e.files.len() < 2 {
        return hint(k, format!("Saves to {}", s.paths.tilde(e.path()))).selectable(true).key("editor-file");
    }
    let mut r = row().key("editor-file").flex_wrap().gap(6.0).items_center().child(text("Save to").font(k.ty.small_medium).color(k.c.text_faint));
    for (i, f) in e.files.iter().enumerate() {
        r = r.child(choice(k, &s.paths.tilde(f), e.file == i).on_press(move |s: &mut State| {
            if let Some(e) = ed(s) {
                e.pick_file(i);
            }
        }).build(k).key(format!("editor-file-{i}")));
    }
    r
}

fn form(e: &Editor, k: &Kit) -> El {
    let mut kinds = row().gap(6.0);
    for (kind, label) in KINDS {
        kinds = kinds.child(choice(k, label, e.kind == kind).on_press(move |s: &mut State| {
            if let Some(e) = ed(s) {
                e.kind = kind;
            }
        }).build(k).key(format!("editor-kind-{label}")));
    }
    let mut out = col().key("editor-fields").w_full().gap(14.0).child(labeled(k, "Transport", kinds));
    match e.kind {
        Kind::Stdio => {
            out = out.child(labeled(k, "Command", input(k, "editor-command", "Command", "npx", &e.command, |s| ed(s).map(|e| &mut e.command))));
            let args = TextArea::new(&e.args)
                .label("Arguments")
                .placeholder("One per line")
                .auto_grow(2, 10)
                .width(None)
                .return_inserts_newline(true)
                .on_edit_opt(|s: &mut State| ed(s).map(|e| &mut e.args))
                .build(k)
                .key("editor-args");
            out = out.child(labeled(k, "Arguments, one per line", args)).child(labeled(k, "Env", pairs(e, k, "variable")));
        }
        Kind::Http => {
            out = out
                .child(labeled(k, "URL", input(k, "editor-url", "URL", "https://example.com/mcp", &e.url, |s| ed(s).map(|e| &mut e.url))))
                .child(labeled(k, "Headers", pairs(e, k, "header")))
                .child(oauth(e, k));
        }
        Kind::WebSocket => {
            out = out.child(labeled(k, "URL", input(k, "editor-url", "URL", "wss://example.com/mcp", &e.url, |s| ed(s).map(|e| &mut e.url))));
        }
    }
    out
}

/// Env or header rows: a name, a value (masked unless secrets show) and Remove.
fn pairs(e: &Editor, k: &Kit, what: &str) -> El {
    let rows = if e.kind == Kind::Stdio { &e.env } else { &e.headers };
    let mut out = col().w_full().gap(6.0);
    for (i, p) in rows.iter().enumerate() {
        let key = input(k, &format!("editor-pair-key-{i}"), "Name", "NAME", &p.key, move |s| ed(s).and_then(|e| e.pairs_mut().get_mut(i)).map(|p| &mut p.key));
        let value = input(k, &format!("editor-pair-value-{i}"), "Value", "value", &p.value, move |s| ed(s).and_then(|e| e.pairs_mut().get_mut(i)).map(|p| &mut p.value));
        out = out.child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(key.w(220.0))
                .child(value.grow(1.0).min_w(0.0))
                .child(small("Remove", ButtonVariant::Ghost).on_press(move |s: &mut State| {
                    if let Some(e) = ed(s) {
                        e.remove_pair(i);
                    }
                }).build(k).key(format!("editor-pair-remove-{i}"))),
        );
    }
    let add = small(&format!("Add {what}"), ButtonVariant::Outline).on_press(|s: &mut State| {
        if let Some(e) = ed(s) {
            e.add_pair();
        }
    });
    out.child(row().child(add.build(k).key("editor-pair-add")))
}

fn oauth_field(k: &Kit, key: &str, label: &str, placeholder: &str, edit: &TextEdit, field: fn(&mut OAuthFields) -> &mut TextEdit) -> El {
    labeled(k, label, input(k, key, label, placeholder, edit, move |s| ed(s).and_then(|e| e.oauth.as_mut()).map(field)))
}

/// A fixed OAuth client for servers that don't register clients on their own.
fn oauth(e: &Editor, k: &Kit) -> El {
    let on = e.oauth.is_some();
    let switch = Switch::new(on)
        .standard()
        .label("Use a fixed OAuth client")
        .on_toggle(|s: &mut State| {
            if let Some(e) = ed(s) {
                e.toggle_oauth();
            }
        })
        .build(k)
        .key("editor-oauth");
    let mut out = col().w_full().gap(10.0).child(switch);
    let Some(o) = &e.oauth else {
        return out.child(hint(k, "Off: mcpu finds or registers a client when you log in."));
    };
    out = out
        .child(oauth_field(k, "editor-client-id", "Client ID", "client ID", &o.client_id, |o| &mut o.client_id))
        .child(oauth_field(k, "editor-client-secret", "Client secret", "optional", &o.client_secret, |o| &mut o.client_secret))
        .child(oauth_field(k, "editor-scope", "Scope", "optional", &o.scope, |o| &mut o.scope))
        .child(oauth_field(k, "editor-redirect", "Redirect URI", "http://127.0.0.1:47613/callback", &o.redirect_uri, |o| &mut o.redirect_uri));
    let mut methods = row().gap(6.0);
    for m in AUTH_METHODS {
        methods = methods.child(choice(k, m, o.method == Some(m)).on_press(move |s: &mut State| {
            if let Some(o) = ed(s).and_then(|e| e.oauth.as_mut()) {
                o.method = if o.method == Some(m) { None } else { Some(m) };
            }
        }).build(k).key(format!("editor-method-{m}")));
    }
    out.child(labeled(k, "Token endpoint auth method", methods))
}
