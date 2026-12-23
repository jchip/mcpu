//! Servers & auth: configured servers with masked secrets, and OAuth login state.

use rune::{El, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Switch};

use super::{card, hint, load_error, mono, muted, scroll_body};
use crate::api::{ApiError, ServerInfo};
use crate::format::shown;
use crate::state::State;

pub fn view(s: &State, k: &Kit) -> El {
    let toolbar = row().w_full().items_center().gap(12.0).child(el().grow(1.0)).child(
        Switch::new(s.reveal)
            .standard()
            .label("Show secrets")
            .key("reveal")
            .on_toggle(|s: &mut State| s.reveal = !s.reveal)
            .build(k),
    );
    let mut body = scroll_body("servers");
    if s.port.is_none() {
        return body.child(muted(k, "Pick a daemon to see its servers."));
    }
    if let Some(Err(e)) = &s.auth {
        body = body.child(load_error(k, "OAuth status", e).key("auth-error"));
    }
    match &s.servers {
        None => body = body.child(muted(k, "Loading…")),
        Some(Err(e)) => body = body.child(load_error(k, "Servers", e)),
        Some(Ok(list)) if list.is_empty() => body = body.child(muted(k, "No servers configured.")),
        Some(Ok(list)) => {
            for server in list {
                body = body.child(server_card(s, k, server));
            }
        }
    }
    col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(toolbar).child(body)
}

fn server_card(s: &State, k: &Kit, server: &ServerInfo) -> El {
    let c = &k.c;
    let mut head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(server.name.clone()).font(k.ty.ui_medium).color(c.text_base))
        .child(Badge::new(server.kind.clone()).variant(BadgeVariant::Subtle).build(k))
        .child(el().grow(1.0));
    if server.kind == "http" {
        head = auth_controls(s, k, server, head);
    }

    let target = match (&server.url, &server.command) {
        (Some(url), _) => url.clone(),
        (None, Some(cmd)) => std::iter::once(cmd.as_str()).chain(server.args.iter().flatten().map(String::as_str)).collect::<Vec<_>>().join(" "),
        (None, None) => String::new(),
    };
    let mut card = card(k).key(format!("server-{}", server.name)).child(head).child(mono(k, target).color(c.text_muted));
    for (title, values) in [("Headers", &server.headers), ("Env", &server.env)] {
        let Some(values) = values.as_ref().filter(|v| !v.is_empty()) else { continue };
        let mut list = col().gap(2.0).child(text(title).font(k.ty.small_medium).color(c.text_faint));
        for (name, value) in values {
            list = list.child(
                row()
                    .gap(12.0)
                    .child(text(name.clone()).font(k.ty.mono).color(c.text_muted))
                    .child(text(shown(value, s.reveal)).font(k.ty.mono).color(c.text_base).selectable(s.reveal)),
            );
        }
        card = card.child(list);
    }
    card
}

/// Login state badge and the login or logout button for an HTTP server.
fn auth_controls(s: &State, k: &Kit, server: &ServerInfo, mut head: El) -> El {
    let name = server.name.clone();
    match &s.auth {
        Some(Err(ApiError::NotAvailable)) | Some(Err(_)) | None => return head,
        Some(Ok(_)) => {}
    }
    let auth = s.auth_for(&server.name);
    let logged_in = auth.is_some_and(|a| a.logged_in);
    let badge = if logged_in {
        Badge::new("Logged in").variant(BadgeVariant::Success)
    } else {
        Badge::new("Not logged in").variant(BadgeVariant::Neutral)
    };
    if let Some(expires) = auth.and_then(|a| a.expires_at.as_deref()).filter(|_| logged_in) {
        // ISO time to `2026-12-24 08:00 UTC`.
        let short: String = expires.replace('T', " ").chars().take(16).collect();
        head = head.child(hint(k, format!("expires {short} UTC")));
    }
    head = head.child(badge.build(k));
    let busy = s.auth_busy.contains(&server.name);
    let button = if busy {
        Button::new(if logged_in { "Logging out…" } else { "Logging in…" }).variant(ButtonVariant::Loading).disabled(true)
    } else if logged_in {
        Button::new("Log out").variant(ButtonVariant::Outline).on_press(move |s: &mut State| s.login(name.clone(), true))
    } else {
        Button::new("Log in").variant(ButtonVariant::Contrast).on_press(move |s: &mut State| s.login(name.clone(), false))
    };
    head.child(button.control_size(ControlSize::Small).build(k).key(format!("auth-{}", server.name)))
}
