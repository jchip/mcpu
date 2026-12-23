//! Daemons & connections: every running daemon with its uptime, and the selected
//! daemon's live connections with a disconnect button.

use rune::{El, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use super::{card, load_error, muted, scroll_body};
use crate::format::{ago, duration, now_ms};
use crate::state::State;

pub fn view(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let mut body = scroll_body("daemons-view").child(text("Daemons").font(k.ty.ui_medium).color(c.text_base));
    match &s.daemons {
        None => body = body.child(muted(k, "Looking for daemons…")),
        Some(list) if list.is_empty() => body = body.child(muted(k, "No running daemons.")),
        Some(list) => {
            for d in list {
                let selected = s.port == Some(d.port);
                let uptime = match s.statuses.get(&d.port) {
                    Some(Ok(st)) => format!("up {}", duration(st.uptime)),
                    Some(Err(e)) => format!("unreachable: {e}"),
                    None => "…".to_owned(),
                };
                let port = d.port;
                let mut line = row()
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .child(text(if d.ppid == 0 { "Shared".to_owned() } else { format!("Session {}", d.ppid) }).font(k.ty.ui_medium).color(c.text_base).w(120.0))
                    .child(text(format!("pid {}", d.pid)).font(k.ty.mono).color(c.text_muted).w(90.0))
                    .child(text(format!("port {}", d.port)).font(k.ty.mono).color(c.text_muted).w(100.0))
                    .child(text(uptime).font(k.ty.ui).color(c.text_base).grow(1.0).shrink().truncate());
                line = if selected {
                    line.child(Badge::new("Selected").variant(BadgeVariant::Accent).build(k))
                } else {
                    line.child(
                        Button::new("Select")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| s.select_daemon(Some(port)))
                            .build(k),
                    )
                };
                body = body.child(card(k).key(format!("daemon-row-{port}")).child(line));
            }
        }
    }

    body = body.child(el().h(8.0)).child(text("Connections").font(k.ty.ui_medium).color(c.text_base));
    if s.port.is_none() {
        return body.child(muted(k, "Pick a daemon to see its connections."));
    }
    match &s.connections {
        None => body.child(muted(k, "Loading…")),
        Some(Err(e)) => body.child(load_error(k, "Connections", e)),
        Some(Ok(list)) if list.is_empty() => body.child(muted(k, "No live connections. Servers connect on first use.")),
        Some(Ok(list)) => {
            let now = now_ms();
            let mut rows = col().w_full().gap(6.0);
            for conn in list {
                let id = conn.id;
                let status = match conn.status.as_str() {
                    "connected" => BadgeVariant::Success,
                    "error" => BadgeVariant::Danger,
                    _ => BadgeVariant::Neutral,
                };
                rows = rows.child(
                    card(k).key(format!("conn-{id}")).child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(12.0)
                            .child(text(format!("#{id}")).font(k.ty.mono).color(c.text_muted).w(40.0))
                            .child(text(conn.server.clone()).font(k.ty.ui_medium).color(c.text_base).w(160.0).truncate())
                            .child(Badge::new(conn.status.clone()).variant(status).build(k))
                            .child(
                                col()
                                    .grow(1.0)
                                    .shrink()
                                    .child(text(format!("connected {}", ago(conn.connected_at, now))).font(k.ty.small).color(c.text_muted))
                                    .child(text(format!("last used {}", ago(conn.last_used, now))).font(k.ty.small).color(c.text_muted)),
                            )
                            .child(
                                Button::new("Disconnect")
                                    .variant(ButtonVariant::Danger)
                                    .control_size(ControlSize::Small)
                                    .on_press(move |s: &mut State| s.disconnect(id))
                                    .build(k)
                                    .key(format!("disconnect-{id}")),
                            ),
                    ),
                );
            }
            body.child(rows)
        }
    }
}
