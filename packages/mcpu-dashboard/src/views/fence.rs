//! Readies tool docs for Markdown: fences sample code they leave bare, so it keeps its lines
//! and colors, and escapes `<` in prose, so `<account name>` is not dropped as HTML.

use std::borrow::Cow;

/// Lines that start a declaration or statement.
const KEYWORDS: &[&str] =
    &["interface ", "declare ", "type ", "const ", "let ", "var ", "function ", "async ", "await ", "return ", "export ", "import ", "class ", "enum "];

/// Wraps runs of bare code blocks (split on blank lines) in fences tagged `json` or `ts`, and
/// escapes `<` in prose. Existing fences, lists and headings keep their shape; a doc with
/// nothing to change comes back as is.
pub fn prep_doc(doc: &str) -> String {
    let lines: Vec<&str> = doc.lines().collect();
    let mut out = String::with_capacity(doc.len() + 64);
    let mut changed = false;
    let mut run: Vec<&str> = Vec::new(); // code lines waiting for their fence
    let mut blanks: Vec<&str> = Vec::new(); // blank lines after the run: inside it if code follows
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            if run.is_empty() { push(&mut out, line) } else { blanks.push(line) }
            i += 1;
            continue;
        }
        // An existing fence: copy it through to its closing line.
        if let Some((ch, n)) = fence_open(line) {
            changed |= flush(&mut run, &mut out);
            blanks.drain(..).chain([line]).for_each(|l| push(&mut out, l));
            i += 1;
            while i < lines.len() {
                let t = lines[i].trim();
                push(&mut out, lines[i]);
                i += 1;
                if t.len() >= n && t.chars().all(|c| c == ch) {
                    break;
                }
            }
            continue;
        }
        // A block: non-blank lines up to a blank line or a fence.
        let start = i;
        while i < lines.len() && !lines[i].trim().is_empty() && fence_open(lines[i]).is_none() {
            i += 1;
        }
        let block = &lines[start..i];
        let at = code_start(block, !run.is_empty());
        let split = at.unwrap_or(block.len());
        if split == 0 {
            run.append(&mut blanks);
        } else {
            // Prose ends the run; a prose lead-in gets a blank line before its fence.
            changed |= flush(&mut run, &mut out);
            blanks.drain(..).for_each(|l| push(&mut out, l));
            // An indented Markdown code block is code: no escapes.
            let indented = at.is_none() && block.iter().all(|l| indent(l) >= 4);
            for l in &block[..split] {
                let l = if indented { Cow::Borrowed(*l) } else { escape_lt(l) };
                changed |= matches!(l, Cow::Owned(_));
                push(&mut out, &l);
            }
            if at.is_some() {
                push(&mut out, "");
            }
        }
        run.extend_from_slice(&block[split..]);
    }
    changed |= flush(&mut run, &mut out);
    blanks.into_iter().for_each(|l| push(&mut out, l));
    if changed { out } else { doc.to_owned() }
}

/// Escapes `<` outside inline code spans, so Markdown shows it rather than drop it as HTML.
/// Autolinks (`<https://...>`, `<mailto:...>`) stay.
fn escape_lt(line: &str) -> Cow<'_, str> {
    if !line.contains('<') {
        return Cow::Borrowed(line);
    }
    let mut s = String::with_capacity(line.len() + 8);
    let mut rest = line;
    let mut span = 0; // backticks that opened the current code span
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            let n = rest.len() - rest.trim_start_matches('`').len();
            if span == n {
                span = 0;
            } else if span == 0 && rest[n..].contains(&"`".repeat(n)) {
                span = n;
            }
            s.push_str(&rest[..n]);
            rest = &rest[n..];
            continue;
        }
        let link = ["http://", "https://", "mailto:"].iter().any(|p| rest[1..].starts_with(p));
        if c == '<' && span == 0 && !link && !s.ends_with('\\') {
            s.push('\\');
        }
        s.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if s.len() == line.len() { Cow::Borrowed(line) } else { Cow::Owned(s) }
}

fn push(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

/// Writes the run as a fenced block; true when there was one.
fn flush(run: &mut Vec<&str>, out: &mut String) -> bool {
    if run.is_empty() {
        return false;
    }
    let body = run.join("\n");
    let ticks = "`".repeat(longest_tick_run(&body).max(2) + 1);
    let lang = if is_json(&body) { "json" } else { "ts" };
    push(out, &format!("{ticks}{lang}"));
    push(out, &body);
    push(out, &ticks);
    run.clear();
    true
}

/// Where a block's code starts: 0 when it is all code, or after a prose lead-in such as
/// `Example:`. `None` when it is not code.
fn code_start(block: &[&str], in_run: bool) -> Option<usize> {
    if block.iter().any(|l| indent(l) == 0 && is_markdown(l.trim())) {
        return None;
    }
    // Indented 4+ is already a Markdown code block, unless it continues a run.
    if !in_run && block.iter().all(|l| indent(l) >= 4) {
        return None;
    }
    if is_code(block) {
        return Some(0);
    }
    let at = block.iter().position(|l| is_strong(l))?;
    (at > 0 && block.len() - at >= 2 && block[..at].iter().all(|l| !is_code_line(l)) && is_code(&block[at..])).then_some(at)
}

/// Most lines look like code, at least one strongly, and none reads as prose.
/// A lone line needs a strong signal.
fn is_code(block: &[&str]) -> bool {
    if let [line] = block {
        let t = line.trim();
        let decl = KEYWORDS.iter().any(|k| t.starts_with(k)) && (t.ends_with(';') || t.ends_with('{'));
        return t.starts_with("//") || t.starts_with("/*") || decl || is_json(t);
    }
    let code = block.iter().filter(|l| is_code_line(l)).count();
    !block.iter().any(|l| is_prose(l)) && block.iter().any(|l| is_strong(l)) && code * 3 >= block.len() * 2
}

fn is_code_line(line: &str) -> bool {
    !is_prose(line) && (is_strong(line) || indent(line) >= 2 || line.contains("=>"))
}

fn is_strong(line: &str) -> bool {
    let t = line.trim();
    !is_prose(line)
        && (t.starts_with("//")
            || t.starts_with("/*")
            || t.starts_with('}')
            || t.starts_with(']')
            || t.ends_with('{')
            || t.ends_with(';')
            || KEYWORDS.iter().any(|k| t.starts_with(k)))
}

/// An unindented sentence: ends in `.`, `:`, `?` or `!`.
fn is_prose(line: &str) -> bool {
    let t = line.trim();
    indent(line) == 0 && !t.starts_with("//") && !t.starts_with("/*") && t.ends_with(['.', ':', '?', '!'])
}

/// List item, heading, quote or table row.
fn is_markdown(t: &str) -> bool {
    let digits = t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    ["- ", "* ", "+ ", "#", "> ", "|"].iter().any(|p| t.starts_with(p)) || (digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") ")))
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// `(char, count)` of a fence opener: 3+ backticks or tildes, indented at most 3.
fn fence_open(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    if indent(line) > 3 {
        return None;
    }
    let ch = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|c| *c == ch).count();
    (n >= 3).then_some((ch, n))
}

/// Docs longer than this many lines start collapsed.
pub const PREVIEW_LINES: usize = 12;

/// The collapsed start of a long doc (as [`prep_doc`] returns it): up to the first code
/// block or [`PREVIEW_LINES`] lines, whichever comes first. `None` for a short doc.
pub fn doc_preview(doc: &str) -> Option<String> {
    let lines: Vec<&str> = doc.lines().collect();
    if lines.len() <= PREVIEW_LINES {
        return None;
    }
    // A doc that opens with code still shows its first lines.
    let cut = lines.iter().position(|l| fence_open(l).is_some()).filter(|&i| i > 0).map_or(PREVIEW_LINES, |i| i.min(PREVIEW_LINES));
    let mut open: Option<(char, usize)> = None;
    for l in &lines[..cut] {
        match open {
            None => open = fence_open(l),
            Some((ch, n)) if l.trim().len() >= n && l.trim().chars().all(|c| c == ch) => open = None,
            Some(_) => {}
        }
    }
    let mut out = lines[..cut].join("\n").trim_end().to_owned();
    if let Some((ch, n)) = open {
        out = format!("{out}\n{}", ch.to_string().repeat(n));
    }
    Some(out)
}

fn longest_tick_run(s: &str) -> usize {
    s.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

fn is_json(s: &str) -> bool {
    let t = s.trim();
    (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<serde::de::IgnoredAny>(t).is_ok()
}

#[cfg(test)]
mod tests {
    use super::{PREVIEW_LINES, doc_preview, prep_doc};

    #[test]
    fn long_docs_preview_up_to_the_first_code_block_or_12_lines() {
        let short = "# Title\n\nOne line.\n\n```sh\necho hi\n```";
        assert_eq!(doc_preview(short), None, "short: shown in full");

        let prose: Vec<String> = (1..=20).map(|i| format!("Line {i}.")).collect();
        let long = prose.join("\n");
        assert_eq!(doc_preview(&long).unwrap().lines().count(), PREVIEW_LINES);

        let with_code = format!("Intro.\n\n```ts\nlet a = 1;\n```\n{long}");
        assert_eq!(doc_preview(&with_code).as_deref(), Some("Intro."), "stops before the first code block");

        // A doc that opens with code shows the first lines, with the fence closed.
        let code_first = format!("~~~~\n{long}\n~~~~");
        let p = doc_preview(&code_first).unwrap();
        assert!(p.starts_with("~~~~\nLine 1.") && p.ends_with("\n~~~~"), "{p}");

        let cf_search = prep_doc(&cf("search"));
        let p = doc_preview(&cf_search).unwrap();
        assert!(p.len() < cf_search.len() && !p.contains("```"), "{p}");
    }

    fn cf(name: &str) -> String {
        let docs: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/cf-docs.json")).unwrap();
        docs[name].as_str().unwrap().to_owned()
    }

    /// The fenced bodies, as (lang, body).
    fn fences(doc: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut cur: Option<(String, Vec<&str>)> = None;
        for l in doc.lines() {
            match (&mut cur, l.strip_prefix("```")) {
                (None, Some(lang)) => cur = Some((lang.to_owned(), Vec::new())),
                (Some(_), Some("")) => {
                    let (lang, body) = cur.take().unwrap();
                    found.push((lang, body.join("\n")));
                }
                (Some((_, body)), _) => body.push(l),
                (None, None) => {}
            }
        }
        found
    }

    /// Lines outside fences.
    fn prose(doc: &str) -> String {
        let mut inside = false;
        doc.lines().filter(|l| if l.starts_with("```") { inside = !inside; false } else { !inside }).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn cloudflare_search_fences_types_and_examples() {
        let out = prep_doc(&cf("search"));
        let f = fences(&out);
        assert_eq!(f.len(), 2, "{out}");
        assert!(f.iter().all(|(lang, _)| lang == "ts"));
        assert!(f[0].1.starts_with("interface OperationInfo {") && f[0].1.ends_with("};"), "{}", f[0].1);
        assert!(f[0].1.contains("interface PathItem {") && f[0].1.contains("declare const spec: {"));
        assert!(f[1].1.starts_with("// Find endpoints by product") && f[1].1.ends_with("return op?.parameters;\n}"));
        let p = prose(&out);
        for s in ["Search the Cloudflare OpenAPI spec.", "Products: cloudforce-one", "Types:", "Examples:"] {
            assert!(p.contains(s), "{s} not prose");
        }
    }

    #[test]
    fn cloudflare_execute_fences_declarations_and_example() {
        let out = prep_doc(&cf("execute"));
        let f = fences(&out);
        assert_eq!(f.len(), 2, "{out}");
        assert!(f.iter().all(|(lang, _)| lang == "ts"));
        assert!(f[0].1.starts_with("interface CloudflareRequestOptions {"));
        assert!(f[0].1.contains("declare const accountId: string;") && f[0].1.ends_with("throws an error."));
        assert!(f[1].1.starts_with("async () => {") && f[1].1.ends_with('}'));
        let p = prose(&out);
        for s in ["Runs JavaScript against", "Available in the code:", "account_id selects", "An account subscription turns on", "Example: Worker with bindings"] {
            assert!(p.contains(s), "{s} not prose");
        }
    }

    #[test]
    fn markdown_and_prose_stay_unchanged() {
        let docs = [
            "Read the complete contents of a file.",
            "Lists issues.\n\n- Filter by `team`\n- Use **limit**\n\n```json\n{ \"team\": \"ENG\" }\n```",
            "Example:\n\n```\ninterface A {\n  b: string;\n}\n```\n",
            "## Usage\n\n1. Pick a team;\n2. return the list {\n\n* const x;\n* let y {",
            "Call it like this:\n\n    const x = 1;\n    run(x);",
            "Returns all items\nthat match the filter.\nUse const values;",
            "Products: a, b, c... (3 total)",
        ];
        for d in docs {
            assert_eq!(prep_doc(d), d);
        }
    }

    #[test]
    fn lt_in_prose_is_escaped_but_not_in_code_or_autolinks() {
        assert_eq!(prep_doc("GET /accounts?name=<exact name> finds one."), "GET /accounts?name=\\<exact name> finds one.\n");
        assert_eq!(prep_doc("Use `Array<T>` or ``a<b``, see <https://x.dev> or <mailto:a@b.c>."), "Use `Array<T>` or ``a<b``, see <https://x.dev> or <mailto:a@b.c>.");
        assert_eq!(prep_doc("Already \\<escaped>."), "Already \\<escaped>.");
        assert_eq!(prep_doc("Example:\n\n    if (a < b) {}"), "Example:\n\n    if (a < b) {}");
        assert_eq!(prep_doc("Lone ` tick then <x>."), "Lone ` tick then \\<x>.\n");
        let out = prep_doc(&cf("execute"));
        assert!(out.contains("headers: { Authorization: \"Bearer \\<upload JWT>\" }."), "prose escaped");
        assert!(out.contains("request<T = CloudflareEnvelope>(options"), "code untouched");
    }

    #[test]
    fn bare_json_gets_json() {
        let out = prep_doc("Body:\n\n{\n  \"rate_plan\": { \"id\": \"r2_paid\" }\n}\n\nThen call it.");
        assert_eq!(out, "Body:\n\n```json\n{\n  \"rate_plan\": { \"id\": \"r2_paid\" }\n}\n```\n\nThen call it.\n");
    }

    #[test]
    fn backticks_in_code_get_a_longer_fence() {
        let out = prep_doc("const s = `a`;\nconst t = ```;");
        assert!(out.starts_with("````ts\n") && out.ends_with("\n````\n"), "{out}");
    }
}
