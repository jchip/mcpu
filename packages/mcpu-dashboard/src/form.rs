//! A tool-call form generated from the tool's JSON schema. Flat string, number, integer,
//! boolean and enum properties get fields; anything else falls back to a JSON textarea.

use rune::TextEdit;
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text,
    Number,
    Integer,
    Bool,
    Enum(Vec<Value>),
}

pub struct Field {
    pub name: String,
    pub kind: FieldKind,
    pub required: bool,
    pub description: Option<String>,
    /// Text, number and integer input.
    pub edit: TextEdit,
    /// Boolean value; `None` is unset and not sent.
    pub on: Option<bool>,
    /// Chosen enum index.
    pub choice: Option<usize>,
}

pub struct Form {
    pub fields: Vec<Field>,
    pub json: TextEdit,
    /// Whether the schema can be shown as fields at all.
    pub supported: bool,
    /// Editing the raw JSON instead of the fields.
    pub raw: bool,
    /// Why the JSON could not go back to the form.
    pub note: Option<String>,
    /// Required parameter names, nested ones included.
    required: Vec<String>,
}

fn schema_type(prop: &Value) -> Option<&str> {
    match prop.get("type") {
        Some(Value::String(t)) => Some(t),
        // `["string", "null"]` style: take the first non-null type.
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).find(|t| *t != "null"),
        _ => None,
    }
}

fn kind_of(prop: &Value) -> Option<FieldKind> {
    if let Some(Value::Array(values)) = prop.get("enum") {
        return Some(FieldKind::Enum(values.clone()));
    }
    match schema_type(prop)? {
        "string" => Some(FieldKind::Text),
        "number" => Some(FieldKind::Number),
        "integer" => Some(FieldKind::Integer),
        "boolean" => Some(FieldKind::Bool),
        _ => None,
    }
}

impl Field {
    /// The value to send; `None` when unset.
    fn value(&self) -> Result<Option<Value>, String> {
        let text = self.edit.text.trim();
        Ok(match &self.kind {
            FieldKind::Text if text.is_empty() => None,
            FieldKind::Text => Some(Value::String(self.edit.text.clone())),
            FieldKind::Number | FieldKind::Integer if text.is_empty() => None,
            FieldKind::Number => {
                let n: f64 = text.parse().map_err(|_| format!("{} must be a number", self.name))?;
                Some(serde_json::Number::from_f64(n).map(Value::Number).ok_or_else(|| format!("{} must be finite", self.name))?)
            }
            FieldKind::Integer => Some(Value::from(text.parse::<i64>().map_err(|_| format!("{} must be an integer", self.name))?)),
            FieldKind::Bool => self.on.map(Value::Bool),
            FieldKind::Enum(values) => self.choice.and_then(|i| values.get(i)).cloned(),
        })
    }
}

/// Display text for an enum value or default.
pub fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl Form {
    pub fn from_schema(schema: &Value) -> Form {
        let empty = Map::new();
        let props = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
        let required: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut fields = Vec::new();
        let mut supported = true;
        for (name, prop) in props {
            let Some(kind) = kind_of(prop) else {
                supported = false;
                continue;
            };
            let default = prop.get("default");
            let is_required = required.contains(&name.as_str());
            let text = match (&kind, default) {
                (FieldKind::Text | FieldKind::Number | FieldKind::Integer, Some(d)) => value_text(d),
                _ => String::new(),
            };
            let on = match (&kind, default) {
                (FieldKind::Bool, Some(Value::Bool(b))) => Some(*b),
                (FieldKind::Bool, _) if is_required => Some(false),
                _ => None,
            };
            let choice = match (&kind, default) {
                (FieldKind::Enum(values), Some(d)) => values.iter().position(|v| v == d),
                _ => None,
            };
            fields.push(Field {
                name: name.clone(),
                kind,
                required: is_required,
                description: prop.get("description").and_then(Value::as_str).map(str::to_owned),
                edit: TextEdit::new(text),
                on,
                choice,
            });
        }
        fields.sort_by_key(|f| !f.required);
        let required = required.into_iter().map(str::to_owned).collect();
        Form { fields, json: TextEdit::new("{}"), supported, raw: !supported, note: None, required }
    }

    /// The `params` object for `_execute`, or a message naming the first bad field.
    pub fn params(&self) -> Result<Value, String> {
        if self.raw {
            let text = self.json.text.trim();
            let value: Value = if text.is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))?
            };
            let Value::Object(map) = &value else {
                return Err("Parameters must be a JSON object".to_owned());
            };
            // The form's rule: absent, null and blank strings are unset.
            let missing: Vec<&str> = self
                .required
                .iter()
                .filter(|name| match map.get(name.as_str()) {
                    None | Some(Value::Null) => true,
                    Some(Value::String(t)) => t.trim().is_empty(),
                    Some(_) => false,
                })
                .map(String::as_str)
                .collect();
            return match missing.len() {
                0 => Ok(value),
                1 => Err(format!("{} is required", missing[0])),
                _ => Err(format!("{} are required", missing.join(", "))),
            };
        }
        self.field_values(true).map(Value::Object)
    }

    /// Values of the set fields. Strict fails on a missing or bad field; otherwise a bad
    /// number is kept as its text, so no typed value is lost.
    fn field_values(&self, strict: bool) -> Result<Map<String, Value>, String> {
        let mut out = Map::new();
        for f in &self.fields {
            let value = match f.value() {
                Ok(v) => v,
                Err(_) if !strict => Some(Value::String(f.edit.text.clone())),
                Err(e) => return Err(e),
            };
            match value {
                Some(v) => {
                    out.insert(f.name.clone(), v);
                }
                None if strict && f.required => return Err(format!("{} is required", f.name)),
                None => {}
            }
        }
        Ok(out)
    }

    /// Switches between fields and raw JSON, carrying the values across. JSON the fields
    /// cannot hold stays in JSON mode, with the reason in `note`.
    pub fn toggle_raw(&mut self) {
        self.note = None;
        if !self.raw {
            let params = Value::Object(self.field_values(false).unwrap_or_default());
            self.json = TextEdit::new(serde_json::to_string_pretty(&params).unwrap_or_default());
            self.raw = true;
        } else if self.supported {
            match self.json_to_fields() {
                Ok(()) => self.raw = false,
                Err(why) => self.note = Some(format!("{why}. Fix the JSON to switch back to the form.")),
            }
        }
    }

    /// Sets every field from the JSON box; fields it leaves out become unset.
    fn json_to_fields(&mut self) -> Result<(), String> {
        let text = self.json.text.trim();
        let value: Value = if text.is_empty() { Value::Object(Map::new()) } else { serde_json::from_str(text).map_err(|e| format!("Invalid JSON: {e}"))? };
        let Value::Object(map) = value else {
            return Err("Parameters must be a JSON object".to_owned());
        };
        if let Some(key) = map.keys().find(|k| !self.fields.iter().any(|f| &f.name == *k)) {
            return Err(format!("{key} is not a form field"));
        }
        let mut set = Vec::new();
        for f in &self.fields {
            let v = map.get(&f.name).unwrap_or(&Value::Null);
            let bad = || format!("{} has a value the form cannot show", f.name);
            let (text, on, choice) = match (&f.kind, v) {
                (_, Value::Null) => (String::new(), None, None),
                (FieldKind::Text, Value::String(t)) => (t.clone(), None, None),
                // A number field keeps typed text, so a bad number round-trips.
                (FieldKind::Number | FieldKind::Integer, Value::String(t)) => (t.clone(), None, None),
                (FieldKind::Number, Value::Number(n)) => (n.to_string(), None, None),
                (FieldKind::Integer, Value::Number(n)) if n.is_i64() || n.is_u64() => (n.to_string(), None, None),
                (FieldKind::Bool, Value::Bool(b)) => (String::new(), Some(*b), None),
                (FieldKind::Enum(values), v) => (String::new(), None, Some(values.iter().position(|x| x == v).ok_or_else(bad)?)),
                _ => return Err(bad()),
            };
            set.push((text, on, choice));
        }
        for (f, (text, on, choice)) in self.fields.iter_mut().zip(set) {
            f.edit = TextEdit::new(text);
            f.on = on;
            f.choice = choice;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "What to find" },
                "limit": { "type": "integer", "default": 10 },
                "ratio": { "type": "number" },
                "exact": { "type": "boolean" },
                "mode": { "enum": ["fast", "full"], "default": "fast" },
                "note": { "type": ["string", "null"] }
            },
            "required": ["query"]
        })
    }

    #[test]
    fn builds_fields_required_first_with_defaults() {
        let form = Form::from_schema(&schema());
        assert!(form.supported && !form.raw);
        assert_eq!(form.fields[0].name, "query");
        assert!(form.fields[0].required);
        assert_eq!(form.fields[0].description.as_deref(), Some("What to find"));
        let limit = form.fields.iter().find(|f| f.name == "limit").unwrap();
        assert_eq!((limit.kind.clone(), limit.edit.text.as_str()), (FieldKind::Integer, "10"));
        let mode = form.fields.iter().find(|f| f.name == "mode").unwrap();
        assert_eq!(mode.choice, Some(0));
        let note = form.fields.iter().find(|f| f.name == "note").unwrap();
        assert_eq!(note.kind, FieldKind::Text);
    }

    #[test]
    fn collects_params_and_skips_unset_optionals() {
        let mut form = Form::from_schema(&schema());
        assert_eq!(form.params(), Err("query is required".to_owned()));
        let set = |form: &mut Form, name: &str, text: &str| {
            form.fields.iter_mut().find(|f| f.name == name).unwrap().edit = TextEdit::new(text);
        };
        set(&mut form, "query", "cats");
        set(&mut form, "ratio", "0.5");
        form.fields.iter_mut().find(|f| f.name == "exact").unwrap().on = Some(true);
        assert_eq!(form.params().unwrap(), json!({ "query": "cats", "limit": 10, "ratio": 0.5, "exact": true, "mode": "fast" }));
        set(&mut form, "limit", "ten");
        assert_eq!(form.params(), Err("limit must be an integer".to_owned()));
    }

    #[test]
    fn nested_schemas_fall_back_to_json() {
        let form = Form::from_schema(&json!({ "properties": { "filter": { "type": "object" }, "q": { "type": "string" } } }));
        assert!(!form.supported && form.raw);
        let mut form = form;
        form.json = TextEdit::new(r#"{ "filter": { "a": 1 } }"#);
        assert_eq!(form.params().unwrap(), json!({ "filter": { "a": 1 } }));
        form.json = TextEdit::new("[1]");
        assert!(form.params().is_err());
        form.json = TextEdit::new("{ nope");
        assert!(form.params().unwrap_err().starts_with("Invalid JSON"));
    }

    #[test]
    fn toggling_to_json_carries_values() {
        let mut form = Form::from_schema(&schema());
        form.fields[0].edit = TextEdit::new("dogs");
        form.toggle_raw();
        assert!(form.raw);
        let v: Value = serde_json::from_str(&form.json.text).unwrap();
        assert_eq!(v["query"], "dogs");
        form.toggle_raw();
        assert!(!form.raw);
    }

    #[test]
    fn toggling_to_json_keeps_values_while_a_field_is_missing_or_bad() {
        let mut form = Form::from_schema(&schema());
        let set = |form: &mut Form, name: &str, text: &str| {
            form.fields.iter_mut().find(|f| f.name == name).unwrap().edit = TextEdit::new(text);
        };
        set(&mut form, "note", "line 1\nline 2");
        set(&mut form, "ratio", "half");
        form.toggle_raw();
        let v: Value = serde_json::from_str(&form.json.text).unwrap();
        assert_eq!(v, json!({ "limit": 10, "ratio": "half", "mode": "fast", "note": "line 1\nline 2" }));
    }

    #[test]
    fn json_mode_checks_required_parameters() {
        let mut form = Form::from_schema(&json!({
            "properties": { "a": { "type": "object" }, "b": { "type": "string" }, "c": { "type": "integer" }, "d": { "type": "string" } },
            "required": ["a", "b", "c"]
        }));
        assert!(form.raw);
        form.json = TextEdit::new(r#"{ "b": "  ", "c": null, "d": "x" }"#);
        assert_eq!(form.params(), Err("a, b, c are required".to_owned()));
        form.json = TextEdit::new(r#"{ "a": {}, "b": "x" }"#);
        assert_eq!(form.params(), Err("c is required".to_owned()));
        form.json = TextEdit::new(r#"{ "a": {}, "b": "x", "c": 0 }"#);
        assert_eq!(form.params().unwrap(), json!({ "a": {}, "b": "x", "c": 0 }));
    }

    #[test]
    fn toggling_back_to_the_form_carries_json_edits() {
        let mut form = Form::from_schema(&schema());
        form.toggle_raw();
        form.json = TextEdit::new(r#"{ "query": "a\nb", "ratio": 0.25, "exact": false, "mode": "full", "note": null }"#);
        form.toggle_raw();
        assert!(!form.raw && form.note.is_none());
        assert_eq!(form.params().unwrap(), json!({ "query": "a\nb", "ratio": 0.25, "exact": false, "mode": "full" }), "limit removed");
        // A bad number carried into JSON as text comes back as text.
        form.toggle_raw();
        form.json = TextEdit::new(r#"{ "query": "q", "limit": "ten" }"#);
        form.toggle_raw();
        assert_eq!(form.params(), Err("limit must be an integer".to_owned()));
    }

    #[test]
    fn json_the_form_cannot_show_stays_json() {
        let cases = [
            ("{ nope", "Invalid JSON"),
            ("[1]", "must be a JSON object"),
            (r#"{ "query": { "x": 1 } }"#, "query"),
            (r#"{ "query": 5 }"#, "query"),
            (r#"{ "other": 1 }"#, "other"),
            (r#"{ "limit": 1.5 }"#, "limit"),
            (r#"{ "mode": "slow" }"#, "mode"),
            (r#"{ "exact": "yes" }"#, "exact"),
        ];
        for (text, why) in cases {
            let mut form = Form::from_schema(&schema());
            form.toggle_raw();
            form.json = TextEdit::new(text);
            form.toggle_raw();
            assert!(form.raw, "{text}");
            assert_eq!(form.json.text, text);
            assert!(form.note.as_deref().is_some_and(|n| n.contains(why)), "{text}: {:?}", form.note);
        }
    }

    #[test]
    fn empty_schema_has_no_fields() {
        let form = Form::from_schema(&Value::Null);
        assert!(form.fields.is_empty() && form.supported);
        assert_eq!(form.params().unwrap(), json!({}));
    }
}
