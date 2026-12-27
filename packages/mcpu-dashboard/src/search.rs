//! Text search shared by the views.

/// True when each word of `query` appears in one of `fields`, ignoring case.
/// An empty query matches everything.
pub fn matches(query: &str, fields: &[&str]) -> bool {
    let query = query.to_lowercase();
    let fields: Vec<String> = fields.iter().map(|f| f.to_lowercase()).collect();
    query.split_whitespace().all(|word| fields.iter().any(|f| f.contains(word)))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn every_word_must_appear_in_some_field_ignoring_case() {
        let fields = ["linear", "list_issues", "ENOENT: no such file"];
        assert!(matches("", &fields));
        assert!(matches("   ", &fields));
        assert!(matches("LINEAR", &fields));
        assert!(matches("enoent", &fields));
        assert!(matches(" issues  linear ", &fields), "words match different fields");
        assert!(!matches("linear github", &fields), "every word must match");
        assert!(!matches("issues_list", &fields));
        assert!(!matches("x", &[]));
    }
}
