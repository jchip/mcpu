//! Logs & activity: the daemon's recent events, newest first, filtered by server and type.

use rune::{El, col, row, text};
use rune_kit::{Badge, BadgeVariant, Kit};

use super::{card, choice, load_error, muted, scroll_body};
use crate::api::{ActivityEvent, ApiError};
use crate::format::clock;
use crate::state::State;

const KINDS: [&str; 5] = ["call", "error", "stderr", "connect", "disconnect"];
/// Rows drawn at once; the log itself keeps the daemon's last 1000.
const SHOWN: usize = 300;

pub fn view(s: &State, k: &Kit) -> El {
    if s.port.is_none() {
        return muted(k, "Pick a daemon to see its activity.");
    }
    if s.activity_error == Some(ApiError::NotAvailable) {
        return load_error(k, "Activity", &ApiError::NotAvailable);
    }

    let mut servers = row().key("filter-server").flex_wrap().gap(6.0).items_center().child(text("Server").font(k.ty.small_medium).color(k.c.text_faint).w(50.0));
    servers = servers.child(choice("All", s.filter_server.is_none()).on_press(|s: &mut State| s.filter_server = None).build(k));
    for name in s.server_names() {
        let on = s.filter_server.as_deref() == Some(name.as_str());
        let label = name.clone();
        servers = servers.child(choice(&label, on).on_press(move |s: &mut State| s.filter_server = Some(name.clone())).build(k));
    }
    let mut kinds = row().key("filter-type").flex_wrap().gap(6.0).items_center().child(text("Type").font(k.ty.small_medium).color(k.c.text_faint).w(50.0));
    kinds = kinds.child(choice("All", s.filter_kind.is_none()).on_press(|s: &mut State| s.filter_kind = None).build(k));
    for kind in KINDS {
        let on = s.filter_kind.as_deref() == Some(kind);
        kinds = kinds.child(choice(kind, on).on_press(move |s: &mut State| s.filter_kind = Some(kind.to_owned())).build(k));
    }

    let mut list = scroll_body("activity-list").gap(4.0);
    if let Some(e) = &s.activity_error {
        list = list.child(load_error(k, "Activity", e));
    }
    let mut shown = 0;
    for event in s.activity.filtered(s.filter_server.as_deref(), s.filter_kind.as_deref()).take(SHOWN) {
        list = list.child(event_row(k, event));
        shown += 1;
    }
    if shown == 0 && s.activity_error.is_none() {
        list = list.child(muted(k, if s.activity.last_seq.is_none() { "Loading…" } else { "No activity yet." }));
    }
    col().w_full().grow(1.0).min_h(0.0).gap(10.0).child(servers).child(kinds).child(list)
}

fn event_row(k: &Kit, e: &ActivityEvent) -> El {
    let c = &k.c;
    let variant = match (e.kind.as_str(), e.ok) {
        ("error", _) | ("call", Some(false)) => BadgeVariant::Danger,
        ("call", _) => BadgeVariant::Success,
        ("stderr", _) => BadgeVariant::Warning,
        _ => BadgeVariant::Subtle,
    };
    let mut what = e.tool.clone().unwrap_or_default();
    if let Some(id) = e.connection_id.filter(|_| what.is_empty()) {
        what = format!("connection #{id}");
    }
    if let Some(ms) = e.duration_ms {
        what = format!("{what}  {ms:.0} ms");
    }
    let mut line = row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(text(clock(e.ts)).font(k.ty.mono).color(c.text_faint).w(70.0))
        .child(row().w(92.0).child(Badge::new(e.kind.clone()).variant(variant).build(k)))
        .child(text(e.server.clone()).font(k.ty.ui_medium).color(c.text_base).w(130.0).shrink().truncate())
        .child(text(what).font(k.ty.ui).color(c.text_muted).w(200.0).shrink().truncate());
    if let Some(msg) = &e.message {
        line = line.child(text(msg.clone()).font(k.ty.small).color(c.text_muted).grow(1.0).shrink().truncate());
    }
    card(k).key(format!("event-{}", e.seq)).py(6.0).child(line)
}
