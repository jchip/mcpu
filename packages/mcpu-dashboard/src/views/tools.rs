//! Tool browser: pick a server and a tool, fill a form generated from its schema, run it.

use rune::{Color, El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::syntax::{Highlighter, SyntaxTheme};
use rune_kit::{Button, ButtonVariant, Callout, Checkbox, ControlSize, Kit, Markdown, MarkdownStyle, TextArea, TextAreaMetrics, TextInput};

use super::fence::{doc_preview, prep_doc};
use super::{choice, hint, load_error, mono, muted, search_box};
use crate::cli::{Fail, Tool};
use crate::form::{Field, FieldKind, Form, value_text};
use crate::state::{State, is_web_link};

pub fn view(s: &State, k: &Kit) -> El {
    if s.active.is_none() {
        return muted(k, "Pick a config in the sidebar.");
    }
    let program = match &s.mcpu {
        Some(p) => format!(
            "Runs {} in {}, with a {} s timeout",
            s.paths.tilde(p),
            s.active.as_ref().map_or(String::new(), |a| s.paths.tilde(&a.target.start_dir(&s.paths))),
            s.settings.tool_timeout()
        ),
        None => "mcpu was not found on PATH. Set its path in Settings.".to_owned(),
    };
    let panes = row()
        .key("tools-view")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(12.0)
        .child(server_list(s, k))
        .child(tool_list(s, k))
        .child(detail(s, k));
    col().w_full().grow(1.0).min_h(0.0).gap(8.0).child(hint(k, program).key("mcpu-program")).child(panes)
}

fn pane(k: &Kit, key: &str, width: Option<f32>) -> El {
    let p = col()
        .key(key.to_owned())
        .h_full()
        .min_h(0.0)
        .padding(8.0)
        .gap(2.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .scroll(ScrollSpec { stick_bottom: false });
    match width {
        Some(w) => p.w(w),
        None => p.grow(1.0).min_w(0.0),
    }
}

fn list_item(k: &Kit, key: String, label: &str, selected: bool) -> El {
    let c = &k.c;
    row()
        .key(key)
        .role("option")
        .label(label.to_owned())
        .checked(selected)
        .focusable(true)
        .w_full()
        .h(28.0)
        .px(8.0)
        .radius(k.radius.md)
        .items_center()
        .fill(if selected { c.layer_03 } else { Color::TRANSPARENT })
        .hover_fill(if selected { c.layer_03 } else { c.hover })
        .child(text(label.to_owned()).font(k.ty.ui).color(if selected { c.text_base } else { c.text_muted }).shrink().truncate())
}

fn server_list(s: &State, k: &Kit) -> El {
    let mut p = pane(k, "tool-servers", Some(170.0)).child(hint(k, "SERVERS").px(8.0).pb(4.0));
    for name in s.server_names() {
        let selected = s.tool_server.as_deref() == Some(name.as_str());
        let label = name.clone();
        p = p.child(list_item(k, format!("tool-server-{name}"), &label, selected).on_press(move |s: &mut State| s.refresh_tools(name.clone())));
    }
    p
}

/// The search box over the tool list. The search stays when the server changes.
fn tool_list(s: &State, k: &Kit) -> El {
    let search = search_box(k, "tool-search", "Search tools", &s.tool_search, |s| &mut s.tool_search).w(220.0);
    col().w(220.0).h_full().min_h(0.0).gap(8.0).child(search).child(tools(s, k).grow(1.0))
}

fn tools(s: &State, k: &Kit) -> El {
    let mut p = pane(k, "tool-list", Some(220.0)).child(hint(k, "TOOLS").px(8.0).pb(4.0));
    let Some(server) = &s.tool_server else {
        return p.child(hint(k, "Pick a server.").px(8.0));
    };
    match &s.tools {
        None => p.child(muted(k, format!("Loading {server}…")).px(8.0)).child(row().px(8.0).pt(4.0).child(cancel_button(s, k, "cancel-list"))),
        Some(Err(e)) => p.child(fail_callout(k, "Could not list tools", e).key("tools-error")),
        Some(Ok(tools)) if tools.is_empty() => p.child(hint(k, "No tools.").px(8.0)),
        Some(Ok(tools)) => {
            let mut shown = 0;
            for (i, tool) in tools.iter().enumerate().filter(|(_, t)| t.matches(&s.tool_search.text)) {
                p = p.child(list_item(k, format!("tool-{}", tool.name), &tool.name, s.tool == Some(i)).on_press(move |s: &mut State| s.select_tool(i)));
                shown += 1;
            }
            if shown == 0 {
                p = p.child(hint(k, format!("No {server} tools match \u{201c}{}\u{201d}.", s.tool_search.text.trim())).px(8.0).key("tools-empty"));
            }
            p
        }
    }
}

fn detail(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let mut p = pane(k, "tool-detail", None).padding(16.0).gap(10.0);
    let (Some(tool), Some(form)) = (s.selected_tool(), &s.form) else {
        return p.child(hint(k, "Pick a tool to see its schema and run it."));
    };
    p = p.child(text(tool.name.clone()).font(k.ty.body_medium).color(c.text_base));
    if let Some(desc) = &tool.description {
        // Long docs start collapsed so the form stays in view.
        let full = prep_doc(desc);
        match doc_preview(&full) {
            None => p = p.child(doc(k, "tool-doc", &full, k.ty.ui, c.text_muted)),
            Some(preview) => {
                let shown = if s.doc_open { &full } else { &preview };
                let toggle = Button::new(if s.doc_open { "Show less" } else { "Show more" })
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut State| s.doc_open = !s.doc_open)
                    .build(k)
                    .key("doc-toggle");
                p = p.child(doc(k, "tool-doc", shown, k.ty.ui, c.text_muted)).child(row().child(toggle));
            }
        }
    }
    p = p.child(form_view(s, k, tool, form));

    let mut actions = row().gap(8.0).items_center().child(
        Button::new(if s.running { "Running…" } else { "Run" })
            .variant(if s.running { ButtonVariant::Loading } else { ButtonVariant::Submit })
            .disabled(s.running)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| s.execute())
            .build(k)
            .key("run"),
    );
    if s.running {
        actions = actions.child(cancel_button(s, k, "cancel-run"));
    }
    if form.supported && !s.running {
        actions = actions.child(
            Button::new(if form.raw { "Use form" } else { "Edit as JSON" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    if let Some(f) = &mut s.form {
                        f.toggle_raw();
                    }
                })
                .build(k)
                .key("toggle-json"),
        );
    }
    p = p.child(actions);

    match &s.result {
        None => {}
        Some(Err(fail)) => p = p.child(fail_callout(k, "Run failed", fail).key("result-error")),
        Some(Ok(output)) => p = p.child(hint(k, "RESULT")).child(code_box(k, "result", output.clone(), is_json(output))),
    }
    p.child(hint(k, "INPUT SCHEMA")).child(code_box(k, "schema", serde_json::to_string_pretty(&tool.input_schema).unwrap_or_default(), true))
}

/// Cancel for the listing or call in flight; disabled once pressed.
fn cancel_button(s: &State, k: &Kit, key: &str) -> El {
    let cancelling = s.cancelling();
    Button::new(if cancelling { "Cancelling…" } else { "Cancel" })
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .disabled(cancelling)
        .on_press(|s: &mut State| s.cancel_run())
        .build(k)
        .key(key.to_owned())
}

/// Errors in red; timeouts and cancels as warnings that say the processes were stopped.
fn fail_callout(k: &Kit, title: &str, fail: &Fail) -> El {
    const STOPPED: &str = "mcpu and the servers it started were stopped.";
    match fail {
        Fail::Error(e) => load_error(k, title, e),
        Fail::TimedOut(_) => {
            Callout::warning().title(fail.to_string()).description(format!("{STOPPED} Change the timeout in Settings.")).build(k)
        }
        Fail::Cancelled => Callout::warning().title(fail.to_string()).description(STOPPED).build(k),
    }
}

/// Monospace text in a box; JSON gets syntax colors.
fn code_box(k: &Kit, key: &str, body: String, json: bool) -> El {
    let spans = json.then(|| Highlighter::builtin().shared_spans(Some("json"), &body, &SyntaxTheme::from_kit(k), 0));
    let mut t = mono(k, body);
    if let Some(spans) = spans {
        t = t.spans_shared(spans);
    }
    col().key(key.to_owned()).w_full().padding(10.0).radius(k.radius.md).fill(k.c.layer_02).child(t)
}

/// Whether a result is a JSON object or array. `cli::result_text` pretty-prints those,
/// so the cheap bracket check skips the parse for most plain text.
fn is_json(s: &str) -> bool {
    let t = s.trim();
    let wrapped = (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']'));
    wrapped && serde_json::from_str::<serde::de::IgnoredAny>(t).is_ok()
}

/// Tool and parameter docs are usually Markdown, often with bare sample code.
fn doc(k: &Kit, key: &str, src: &str, font: TextStyle, color: Color) -> El {
    let style = MarkdownStyle::from_kit(k).body_font(font).text(color).paragraph_margin(0.0, 6.0).code_block(k.c.layer_02, k.c.border_muted);
    Markdown::new(prep_doc(src))
        .key(key.to_owned())
        .link_targets(is_web_link)
        .on_link(|s: &mut State, url| s.open_link(url))
        .render(&style)
}

fn form_view(_s: &State, k: &Kit, _tool: &Tool, form: &Form) -> El {
    let mut out = col().key("form").w_full().gap(10.0);
    if form.raw {
        if !form.supported {
            out = out.child(hint(k, "This schema has nested values, so parameters are edited as JSON."));
        }
        if let Some(note) = &form.note {
            out = out.child(Callout::warning().title("Still editing as JSON").description(note.clone()).build(k).key("json-note"));
        }
        // Monospace, like the schema box below it.
        let mut mono_kit = k.clone();
        mono_kit.metrics.text_area = Some(TextAreaMetrics { style: k.ty.mono, ..TextAreaMetrics::kit(k) });
        return out.child(
            TextArea::new(&form.json)
                .label("Parameters (JSON)")
                .rows(6)
                .width(None)
                .return_inserts_newline(true)
                .on_edit_opt(|s: &mut State| s.form.as_mut().map(|f| &mut f.json))
                .build(&mono_kit)
                .key("params-json"),
        );
    }
    if form.fields.is_empty() {
        return out.child(hint(k, "This tool takes no parameters."));
    }
    for (i, field) in form.fields.iter().enumerate() {
        out = out.child(field_view(k, i, field));
    }
    out
}

fn field_view(k: &Kit, i: usize, f: &Field) -> El {
    let c = &k.c;
    let kind = match &f.kind {
        FieldKind::Text => "string",
        FieldKind::Number => "number",
        FieldKind::Integer => "integer",
        FieldKind::Bool => "boolean",
        FieldKind::Enum(_) => "enum",
    };
    let label = row()
        .gap(6.0)
        .items_center()
        .child(text(f.name.clone()).font(k.ty.ui_medium).color(c.text_base))
        .child(text(if f.required { format!("{kind} · required") } else { kind.to_owned() }).font(k.ty.small).color(c.text_faint));
    let mut col = col().key(format!("field-{}", f.name)).w_full().gap(4.0).child(label);
    if let Some(desc) = &f.description {
        col = col.child(doc(k, &format!("field-doc-{}", f.name), desc, k.ty.small, c.text_faint));
    }
    let input = match &f.kind {
        // Strings may be Markdown bodies: Return adds a line, and the box grows with them.
        FieldKind::Text => TextArea::new(&f.edit)
            .label(f.name.clone())
            .placeholder(kind)
            .auto_grow(1, 12)
            .width(None)
            .return_inserts_newline(true)
            .indent_with_tab(false)
            .on_edit_opt(move |s: &mut State| s.form.as_mut().and_then(|f| f.fields.get_mut(i)).map(|f| &mut f.edit))
            .build(k)
            .key(format!("input-{}", f.name)),
        FieldKind::Number | FieldKind::Integer => TextInput::new(&f.edit)
            .label(f.name.clone())
            .placeholder(kind)
            .on_edit_opt(move |s: &mut State| s.form.as_mut().and_then(|f| f.fields.get_mut(i)).map(|f| &mut f.edit))
            .build(k)
            .key(format!("input-{}", f.name)),
        FieldKind::Bool => Checkbox::new(f.on.unwrap_or(false))
            .label(if f.on.is_none() { "unset".to_owned() } else { f.on.unwrap_or(false).to_string() })
            .on_toggle(move |s: &mut State| {
                if let Some(field) = s.form.as_mut().and_then(|f| f.fields.get_mut(i)) {
                    field.on = Some(!field.on.unwrap_or(false));
                }
            })
            .build(k)
            .key(format!("input-{}", f.name)),
        FieldKind::Enum(values) => {
            let mut r = row().gap(6.0).key(format!("input-{}", f.name));
            for (j, v) in values.iter().enumerate() {
                let on = f.choice == Some(j);
                r = r.child(
                    choice(&value_text(v), on)
                        .on_press(move |s: &mut State| {
                            if let Some(field) = s.form.as_mut().and_then(|f| f.fields.get_mut(i)) {
                                field.choice = if field.choice == Some(j) { None } else { Some(j) };
                            }
                        })
                        .build(k),
                );
            }
            r
        }
    };
    col.child(input).child(el())
}

#[cfg(test)]
mod tests {
    use super::is_json;

    #[test]
    fn only_json_objects_and_arrays_get_json_colors() {
        assert!(is_json("{\n  \"a\": 1\n}"));
        assert!(is_json("[1, 2]\n"));
        assert!(!is_json("hello from /tmp/notes.txt"));
        assert!(!is_json("{ not json }"));
        assert!(!is_json("[INFO] started [ok]"));
        assert!(!is_json("42"));
    }
}
