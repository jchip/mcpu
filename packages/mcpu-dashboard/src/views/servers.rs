//! Servers & auth: the active config's merged servers, file errors, and OAuth login state.

use rune::{El, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Kit, Switch};

use super::{card, choice, copy_button, hint, load_error, mono, muted, note, primary, scroll_body, search_box};
use crate::config::{ServerConfig, Transport};
use crate::editor::Deleting;
use crate::format::{duration, now_ms, parse_iso, shown};
use crate::oauth::store::entry_key;
use crate::probe::Probe;
use crate::state::{AuthAction, LoginState, SERVER_FILTERS, State};

pub fn view(s: &State, k: &Kit) -> El {
    if let Some(e) = &s.editor {
        return super::editor::view(s, e, k);
    }
    let mut toolbar = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(search_box(k, "server-search", "Search name, URL or command", &s.server_search, |s| &mut s.server_search).w(280.0).shrink().min_w(120.0).mr(6.0))
        .child(choice(k, "All", s.server_filter.is_none()).on_press(|s: &mut State| s.server_filter = None).build(k).key("server-filter-all"));
    for (filter, label) in SERVER_FILTERS {
        let key = format!("server-filter-{}", label.to_lowercase().replace(' ', "-"));
        toolbar = toolbar.child(choice(k, label, s.server_filter == Some(filter)).on_press(move |s: &mut State| s.server_filter = Some(filter)).build(k).key(key));
    }
    let toolbar = toolbar
        .child(el().grow(1.0))
        .child(Switch::new(s.reveal).standard().label("Show secrets").key("reveal").on_toggle(|s: &mut State| s.toggle_reveal()).build(k))
        .child(small("Add server", ButtonVariant::Outline).disabled(s.active.is_none()).on_press(|s: &mut State| s.open_add()).build(k).key("server-add"));
    let mut body = scroll_body("servers");
    let Some(active) = &s.active else {
        return body.child(muted(k, "Pick a config in the sidebar."));
    };
    if let Err(e) = &s.auth {
        body = body.child(load_error(s, k, "Could not read OAuth status", e).key("auth-error"));
    }
    for (i, (path, err)) in s.loaded.errors.iter().enumerate() {
        body = body.child(load_error(s, k, format!("{} was skipped", s.paths.tilde(path)), err).key(format!("config-error-{i}")));
    }
    if s.loaded.servers.is_empty() {
        let msg = if active.sources.is_empty() { "No config files found." } else { "No servers configured." };
        body = body.child(muted(k, msg));
    }
    let mut shown = 0;
    for server in s.loaded.by_name().into_iter().filter(|sv| s.server_shown(sv)) {
        body = body.child(server_card(s, k, server));
        shown += 1;
    }
    if shown == 0 && !s.loaded.servers.is_empty() {
        body = body.child(muted(k, "No servers match.").key("servers-empty"));
    }
    col().w_full().grow(1.0).min_h(0.0).gap(12.0).child(toolbar).child(body)
}

fn server_card(s: &State, k: &Kit, server: &ServerConfig) -> El {
    let c = &k.c;
    let mut head = row().w_full().items_center().gap(8.0).child(text(server.name.clone()).font(k.ty.body_medium).color(c.text_base).selectable(true));
    if let Some((url, _)) = server.oauth_target() {
        head = head.child(auth_badge(s, k, &server.name, url));
    }
    head = head.child(Badge::new(server.kind()).variant(BadgeVariant::Subtle).build(k));
    // With one config file every server comes from it, so the source only shows with several.
    if s.active.as_ref().is_some_and(|a| a.sources.len() > 1) {
        head = head.child(note(k, format!("from {}", s.paths.tilde(&server.source))).shrink().truncate());
    }
    head = head.child(el().grow(1.0));
    if let Some((url, _)) = server.oauth_target() {
        head = auth_controls(s, k, &server.name, url, head);
    } else if matches!(server.transport, Transport::Http { .. }) {
        head = head.child(hint(k, "auth by header"));
    }
    let (edit, delete) = (server.name.clone(), server.name.clone());
    head = head
        .child(small("Edit", ButtonVariant::GhostMuted).on_press(move |s: &mut State| s.open_edit(&edit)).build(k).key(format!("edit-{}", server.name)))
        .child(small("Delete", ButtonVariant::GhostMuted).on_press(move |s: &mut State| s.ask_delete(&delete)).build(k).key(format!("delete-{}", server.name)));

    let (headers, env) = match &server.transport {
        Transport::Stdio { env, .. } => (None, Some(env)),
        Transport::Http { headers, .. } => (Some(headers), None),
        Transport::WebSocket { .. } => (None, None),
    };
    // The URL or command sits in a gray well, so it reads as data apart from the header.
    let target = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .pl(10.0)
        .pr(4.0)
        .py(4.0)
        .radius(k.radius.md)
        .fill(c.page)
        .child(mono(k, server.target()).wrap_anywhere().grow(1.0).shrink().min_w(0.0).key(format!("target-{}", server.name)))
        .child(copy_button(s, k, &format!("copy-target-{}", server.name), &server.target()));
    let mut card = card(k).key(format!("server-{}", server.name)).child(head).child(target);
    if let Some((url, _)) = server.oauth_target()
        && let Some(Some(Probe::Unreachable(e))) = s.probe(url)
    {
        card = card.child(note(k, format!("Could not reach the server: {e}")).key(format!("probe-error-{}", server.name)));
    }
    if let Some((url, _)) = server.oauth_target() {
        let stale = s.stale_logins(&server.name, url);
        if !stale.is_empty() && s.auth_job(&server.name, url).is_none() {
            let name = server.name.clone();
            let msg = format!("Still logged in under a URL not in config: {}", stale.join(", "));
            card = card.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .key(format!("stale-{}", server.name))
                    .child(note(k, msg).shrink().min_w(0.0))
                    .child(
                        small("Log out", ButtonVariant::Outline)
                            .on_press(move |s: &mut State| s.start_auth(&name, AuthAction::Logout))
                            .build(k)
                            .key(format!("logout-stale-{}", server.name)),
                    ),
            );
        }
    }
    if let Some((url, _)) = server.oauth_target()
        && s.auth_meta(&server.name, url).is_some_and(|m| m.logged_in)
    {
        card = card.child(auto_refresh(s, k, &server.name, url));
    }
    for (title, values) in [("Headers", headers), ("Env", env)] {
        let Some(values) = values.filter(|v| !v.is_empty()) else { continue };
        let mut list = col().gap(2.0).child(text(title).font(k.ty.small_medium).color(c.text_faint));
        for (name, value) in values {
            list = list.child(
                row()
                    .gap(12.0)
                    .child(text(name.clone()).font(k.ty.mono).color(c.text_muted).selectable(true))
                    .child(text(shown(value, s.reveal)).font(k.ty.mono).color(c.text_base).selectable(s.reveal)),
            );
        }
        card = card.child(list);
    }
    if let Some(url) = s.auth_job(&server.name, server.oauth_target().map_or("", |t| t.0)).and_then(|j| j.url.clone()) {
        let copy = copy_button(s, k, &format!("copy-auth-url-{}", server.name), &url);
        card = card
            .child(hint(k, "If the browser did not open, visit:"))
            .child(row().w_full().gap(6.0).items_center().child(mono(k, url).wrap_anywhere().shrink().min_w(0.0).key(format!("auth-url-{}", server.name))).child(copy));
    }
    match &s.deleting {
        Some(d) if d.name == server.name => card.child(confirm_delete(s, k, d)),
        _ => card,
    }
}

/// Asks before a delete, and says the login stays.
fn confirm_delete(s: &State, k: &Kit, d: &Deleting) -> El {
    let file = s.paths.tilde(d.path());
    let mut c = Callout::danger()
        .title(format!("Delete {}?", d.name))
        .description(format!(
            "This removes it from {file}. The file as it was is kept in {file}.bak. Its OAuth login is not touched; log out first to remove that too."
        ))
        .action(small("Delete", ButtonVariant::Danger).on_press(|s: &mut State| s.confirm_delete()).build(k).key("delete-confirm"))
        .action(small("Cancel", ButtonVariant::Ghost).on_press(|s: &mut State| s.deleting = None).build(k).key("delete-cancel"));
    if let Some(e) = &d.error {
        c = c.child(text(e.clone()).font(k.ty.ui).color(k.c.danger.fg).wrap().w_full().selectable(true).key("delete-error"));
    }
    c.build(k).key(format!("confirm-delete-{}", d.name))
}

/// The login's own auto-refresh switch, and why its last automatic refresh failed.
fn auto_refresh(s: &State, k: &Kit, server: &str, url: &str) -> El {
    let key = entry_key(server, url);
    let on = s.settings.auto_refresh_for(&key);
    let k2 = key.clone();
    let mut r = row().w_full().gap(12.0).items_center().child(
        Switch::new(on)
            .standard()
            .label("Refresh automatically")
            .on_toggle(move |s: &mut State| {
                let on = s.settings.auto_refresh_for(&k2);
                s.set_auto_refresh(&k2, !on);
            })
            .build(k)
            .key(format!("auto-refresh-{server}")),
    );
    if let Some(e) = s.refresh_failed(&key) {
        let then = if on { " Retrying in a few minutes." } else { "" };
        r = r.child(note(k, format!("Automatic refresh failed: {e}.{then}")).shrink().min_w(0.0).key(format!("auto-refresh-error-{server}")));
    }
    r
}

fn small(label: &str, variant: ButtonVariant) -> Button {
    Button::new(label.to_owned()).variant(variant).control_size(ControlSize::Small)
}

/// Login state badge, shown next to the server's name.
fn auth_badge(s: &State, k: &Kit, server: &str, url: &str) -> El {
    let badge = match s.login_state(server, url) {
        LoginState::LoggedIn => Badge::new("Logged in").variant(BadgeVariant::Success),
        LoginState::Expired => Badge::new("Expired").variant(BadgeVariant::Warning),
        LoginState::Checking => Badge::new("Checking…").variant(BadgeVariant::Subtle),
        LoginState::Open => Badge::new("No login needed").variant(BadgeVariant::Success),
        LoginState::Unreachable => Badge::new("Unreachable").variant(BadgeVariant::Warning),
        LoginState::LoggedOut => Badge::new("Not logged in").variant(BadgeVariant::Neutral),
    };
    badge.build(k).key(format!("auth-state-{server}"))
}

/// Expiry and login buttons for a server that can log in.
fn auth_controls(s: &State, k: &Kit, server: &str, url: &str, mut head: El) -> El {
    let state = s.login_state(server, url);
    let expires = s.auth_meta(server, url).filter(|m| m.logged_in).and_then(|m| m.tokens_expire_at.as_deref()).and_then(parse_iso);
    if let Some(t) = expires {
        let now = now_ms();
        let when = if t <= now { format!("expired {} ago", duration((now - t) as f64 / 1000.0)) } else { format!("expires in {}", duration((t - now) as f64 / 1000.0)) };
        head = head.child(note(k, when).key(format!("expiry-{server}")));
    }
    let (name, key) = (server.to_owned(), format!("auth-{server}"));
    if let Some(job) = s.auth_job(server, url) {
        let label = match job.action {
            AuthAction::Login => "Waiting for browser…",
            AuthAction::Refresh => "Refreshing…",
            AuthAction::Logout => "Logging out…",
        };
        head = head.child(small(label, ButtonVariant::Loading).disabled(true).build(k).key(key));
        if job.action == AuthAction::Login {
            let u = url.to_owned();
            head = head.child(small("Cancel", ButtonVariant::Ghost).on_press(move |s: &mut State| s.cancel_login(&name, &u)).build(k).key(format!("cancel-{server}")));
        }
        return head;
    }
    if matches!(state, LoginState::LoggedIn | LoginState::Expired) {
        if state == LoginState::Expired {
            let n = name.clone();
            head = head.child(
                primary(k, "Refresh").on_press(move |s: &mut State| s.start_auth(&n, AuthAction::Refresh)).build(k).key(format!("refresh-{server}")),
            );
        }
        return head.child(small("Log out", ButtonVariant::Outline).on_press(move |s: &mut State| s.start_auth(&name, AuthAction::Logout)).build(k).key(key));
    }
    match state {
        LoginState::Checking | LoginState::Open => return head,
        LoginState::Unreachable => {
            let u = url.to_owned();
            head = head.child(small("Retry", ButtonVariant::Ghost).on_press(move |s: &mut State| s.retry_probe(&u)).build(k).key(format!("retry-{server}")));
        }
        _ => {}
    }
    head.child(primary(k, "Log in").on_press(move |s: &mut State| s.start_auth(&name, AuthAction::Login)).build(k).key(key))
}
