//! Activity: events mcpu CLI runs logged, newest first, filtered by server and type and searched.

use rune::{El, col, row, text};
use rune_kit::{Badge, BadgeVariant, Kit};

use super::{choice, muted, note, scroll_body, search_box};
use crate::activity::ActivityEvent;
use crate::format::clock;
use crate::state::State;

const KINDS: [&str; 5] = ["call", "error", "stderr", "connect", "disconnect"];
/// Rows drawn at once; the log itself keeps the last 1000.
const SHOWN: usize = 300;

pub fn view(s: &State, k: &Kit) -> El {
    let search = search_box(k, "activity-search", "Search tool, server or message", &s.activity_search, |s| &mut s.activity_search).w(320.0);
    let mut servers = row().key("filter-server").flex_wrap().gap(6.0).items_center().child(text("Server").font(k.ty.small_medium).color(k.c.text_faint).w(50.0));
    servers = servers.child(choice(k, "All", s.filter_server.is_none()).on_press(|s: &mut State| s.filter_server = None).build(k));
    for name in s.activity.servers() {
        let on = s.filter_server.as_deref() == Some(name.as_str());
        let label = name.clone();
        servers = servers.child(choice(k, &label, on).on_press(move |s: &mut State| s.filter_server = Some(name.clone())).build(k));
    }
    let mut kinds = row().key("filter-type").flex_wrap().gap(6.0).items_center().child(text("Type").font(k.ty.small_medium).color(k.c.text_faint).w(50.0));
    kinds = kinds.child(choice(k, "All", s.filter_kind.is_none()).on_press(|s: &mut State| s.filter_kind = None).build(k));
    for kind in KINDS {
        let on = s.filter_kind.as_deref() == Some(kind);
        kinds = kinds.child(choice(k, kind, on).on_press(move |s: &mut State| s.filter_kind = Some(kind.to_owned())).build(k));
    }

    // One white panel with a divider between rows, like a table.
    let mut list = k.elevate(scroll_body("activity-list").gap(0.0).radius(k.radius.lg).fill(k.c.bg_base), &k.elevation.raised);
    let mut shown = 0;
    for event in s.activity.filtered(s.filter_server.as_deref(), s.filter_kind.as_deref(), &s.activity_search.text).take(SHOWN) {
        list = list.child(event_row(k, event));
        shown += 1;
    }
    if shown == 0 {
        let msg = if !s.activity.loaded() {
            "Loading…"
        } else if s.activity.events.is_empty() {
            "No activity yet."
        } else {
            "No events match."
        };
        list = list.child(muted(k, msg).padding(14.0).key("activity-empty"));
    }
    let source = format!("Tailing {}", s.paths.tilde(&s.activity_dir().join(crate::activity::FILE)));
    col().w_full().grow(1.0).min_h(0.0).gap(10.0).child(note(k, source).key("activity-source")).child(search).child(servers).child(kinds).child(list)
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
    if let Some(ms) = e.duration_ms {
        what = format!("{what}  {ms:.0} ms");
    }
    // One selection across the row's texts, so a drag copies the whole event.
    let mut line = row()
        .w_full()
        .items_center()
        .gap(10.0)
        .selection_group(true)
        .child(text(clock(e.ts)).font(k.ty.mono).color(c.text_faint).w(70.0).selectable(true))
        .child(row().w(92.0).child(Badge::new(e.kind.clone()).variant(variant).build(k)))
        .child(text(e.server.clone()).font(k.ty.ui_medium).color(c.text_base).w(130.0).shrink().truncate().selectable(true))
        .child(text(what).font(k.ty.ui).color(c.text_muted).w(200.0).shrink().truncate().selectable(true));
    if let Some(msg) = &e.message {
        line = line.child(text(msg.clone()).font(k.ty.small).color(c.text_muted).grow(1.0).shrink().truncate().selectable(true).key(format!("event-message-{}", e.seq)));
    }
    row().key(format!("event-{}", e.seq)).w_full().px(14.0).py(8.0).border_sides([0.0, 0.0, 1.0, 0.0], c.border_muted).child(line)
}
