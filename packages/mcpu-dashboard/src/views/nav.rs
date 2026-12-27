//! The sidebar: view navigation on top, the config picker below, and "add config" at the bottom.
//! Collapsed, it is a rail of view icons.

use rune::{Color, El, Icon, col, icon, rule, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit};

use super::{configs, selected_fill};
use crate::state::{State, TABS, Tab};

pub const WIDTH: f32 = 260.0;
pub const RAIL_WIDTH: f32 = 52.0;
/// The band the macOS window buttons sit in. AppKit puts them at y 6, 14 pt tall, so a 26 pt
/// band shares their center line.
const TITLE_BAND: f32 = 26.0;

// Nav icons. Rune kit only ships component glyphs, so these are drawn here, in the style of
// the OpenCode theme's icon catalog.
static SERVERS: Icon = Icon {
    name: "nav-servers",
    view: 16.0,
    body: r#"<path d="M1.5 10.5v4h13v-4m-13 0h13m0 0V6.5l-3-5H4.5l-3 5v4m0-4h13" stroke-linecap="square" stroke-linejoin="round" stroke="currentColor"/><path d="M12.5 12.5h-1m1-4h-1" stroke-linecap="round" stroke="currentColor"/>"#,
};
static TOOLS: Icon = Icon {
    name: "nav-tools",
    view: 16.0,
    body: r#"<path d="M4.5 11.5l3-3-3-3m7 6H8.5" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/><path d="M1.5 14.25V1.75C1.5 1.61193 1.61193 1.5 1.75 1.5H14.25C14.3881 1.5 14.5 1.61193 14.5 1.75V14.25c0 .1381-.1119.25-.25.25H1.75C1.61193 14.5 1.5 14.3881 1.5 14.25Z" stroke-linecap="round" stroke="currentColor"/>"#,
};
static ACTIVITY: Icon = Icon {
    name: "nav-activity",
    view: 16.0,
    body: r#"<path d="M1 8.5h3l2-5.5 4 10 2-4.5h3" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};
static SETTINGS: Icon = Icon {
    name: "nav-settings",
    view: 16.0,
    body: r#"<path d="M1.5 11V5L8 1 14.5 5V11L8 15 1.5 11Z" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/><path d="M10.5 8c0 1.38071-1.11929 2.5-2.5 2.5C6.61929 10.5 5.5 9.38071 5.5 8 5.5 6.61929 6.61929 5.5 8 5.5c1.38071 0 2.5 1.11929 2.5 2.5Z" stroke="currentColor"/>"#,
};

fn tab_icon(tab: Tab) -> &'static Icon {
    match tab {
        Tab::Servers => &SERVERS,
        Tab::Tools => &TOOLS,
        Tab::Activity => &ACTIVITY,
        Tab::Settings => &SETTINGS,
    }
}

/// `inset` is how far the window buttons reach from the left edge, 0 when there are none
/// (full screen). The header shares their band and starts past them.
pub fn sidebar(s: &State, k: &Kit, inset: f32) -> El {
    if s.settings.sidebar_collapsed {
        return rail(s, k, inset);
    }
    let c = &k.c;
    let header = row()
        .w_full()
        .h(if inset > 0.0 { TITLE_BAND } else { 44.0 })
        .mb(if inset > 0.0 { 8.0 } else { 0.0 })
        .pl(if inset > 0.0 { inset + 12.0 } else { 18.0 })
        .pr(10.0)
        .items_center()
        .child(text("mcpu").font(k.ty.body_medium).color(c.text_base).grow(1.0))
        .child(toggle(k, "Collapse sidebar"));
    let mut nav = col().key("nav").w_full().px(8.0).pb(10.0).gap(2.0).role("tablist").label("Views");
    for (tab, name) in TABS {
        nav = nav.child(nav_item(s, k, tab, name, false));
    }
    col()
        .key("sidebar")
        .w(WIDTH)
        .h_full()
        .fill(fill(k))
        .border_sides([0.0, 1.0, 0.0, 0.0], c.border_base)
        .child(header)
        .child(nav)
        .child(rule(1.0, c.border_base).w_full())
        .child(configs::picker(s, k))
        .child(configs::add_controls(s, k))
}

/// The collapsed sidebar: the expand toggle and one icon per view. The window buttons are
/// wider than the rail, so the toggle goes under their band.
fn rail(s: &State, k: &Kit, inset: f32) -> El {
    let c = &k.c;
    let mut nav = col().key("nav").w_full().gap(4.0).items_center().role("tablist").label("Views");
    for (tab, name) in TABS {
        nav = nav.child(nav_item(s, k, tab, name, true));
    }
    col()
        .key("sidebar")
        .w(RAIL_WIDTH)
        .h_full()
        .items_center()
        .gap(10.0)
        .fill(fill(k))
        .border_sides([0.0, 1.0, 0.0, 0.0], c.border_base)
        .pt(if inset > 0.0 { TITLE_BAND } else { 0.0 })
        .child(row().h(44.0).items_center().child(toggle(k, "Expand sidebar")))
        .child(nav)
}

/// A shade apart from the gray page, so the sidebar and the main pane read as two areas.
fn fill(k: &Kit) -> Color {
    if k.dark { rune_kit::over(k.c.black.alpha(0.25), k.c.page) } else { rune_kit::over(k.c.hover, k.c.page) }
}

fn toggle(k: &Kit, label: &str) -> El {
    IconButton::new(&rune_kit::shell::SIDEBAR)
        .variant(IconButtonVariant::GhostMuted)
        .label(label.to_owned())
        .help(label.to_owned())
        .on_press(|s: &mut State| s.toggle_sidebar())
        .build(k)
        .key("sidebar-toggle")
}

/// One view tab. The selected one is an accent-tinted pill with an accent bar: the page you are on.
fn nav_item(s: &State, k: &Kit, tab: Tab, name: &str, compact: bool) -> El {
    let c = &k.c;
    let selected = s.tab == tab;
    let bar = col().w(3.0).h(16.0).radius(1.5).fill(if selected { c.bg_accent } else { Color::TRANSPARENT });
    let glyph = icon(tab_icon(tab), 16.0).color(if selected { c.icon_accent } else { c.icon_muted });
    let item = row()
        .key(format!("tab-{tab:?}").to_lowercase())
        .role("tab")
        .label(name)
        .checked(selected)
        .focusable(true)
        .h(32.0)
        .radius(k.radius.md)
        .items_center()
        .fill(if selected { selected_fill(k) } else { Color::TRANSPARENT })
        .hover_fill(if selected { selected_fill(k) } else { c.hover })
        .on_press(move |s: &mut State| s.show_tab(tab));
    if compact {
        return item.w(40.0).help(name.to_owned()).child(bar).child(row().grow(1.0).justify_center().child(glyph));
    }
    item.w_full()
        .gap(9.0)
        .pr(10.0)
        .child(bar)
        .child(glyph)
        .child(text(name).font(if selected { k.ty.ui_medium } else { k.ty.ui }).color(if selected { c.text_base } else { c.text_muted }))
}
