//! A validator for the part of the KDL Schema language
//! (<https://github.com/kdl-org/kdl/blob/main/SCHEMA-SPEC.md>) that
//! `schemas/component-list.schema.kdl` uses.
//!
//! [`KEYWORDS`] lists that part; [`Schema::parse`] refuses a schema that uses
//! anything else instead of ignoring it. A `ref` names a definition by id
//! (`[id="..."]`) and has nothing of its own to merge with it; `>=` and `<=`
//! bound integers only. As the language has it, what a schema does not name is
//! not allowed.

use kdl::{KdlDocument, KdlNode, KdlValue};

/// Each structural keyword and the keywords it can hold.
const KEYWORDS: [(&str, &[&str]); 6] = [
    ("document", &["info", "node", "definitions"]),
    ("definitions", &["node", "value"]),
    ("node", &["min", "max", "value", "prop", "children"]),
    ("children", &["node"]),
    ("value", &["min", "max", "type", ">=", "<="]),
    ("prop", &["required", "type"]),
];

/// A parsed schema.
#[derive(Debug)]
pub struct Schema {
    document: KdlDocument,
}

impl Schema {
    /// Parse the schema `text`.
    ///
    /// # Errors
    ///
    /// A KDL syntax error, anything but one `document` node, a keyword this
    /// validator does not implement, or a `ref` that names no definition.
    pub fn parse(text: &str) -> Result<Self, String> {
        let document = KdlDocument::parse_v2(text).map_err(|error| format!("{error:?}"))?;
        let [root] = document.nodes() else {
            return Err("a schema is one `document` node".to_string());
        };
        if root.name().value() != "document" {
            return Err("a schema is one `document` node".to_string());
        }
        let schema = Self {
            document: document.clone(),
        };
        schema.check_keywords(root)?;
        Ok(schema)
    }

    /// What in `document` breaks the schema, one message each: empty if it is valid.
    pub fn violations(&self, document: &KdlDocument) -> Vec<String> {
        let mut violations = Vec::new();
        self.check_nodes(
            &self.document.nodes()[0],
            document.nodes(),
            "the document",
            &mut violations,
        );
        violations
    }

    /// Refuse a keyword under `rule` that this validator does not implement,
    /// or a malformed one.
    fn check_keywords(&self, rule: &KdlNode) -> Result<(), String> {
        let keyword = rule.name().value();
        if rule.get("ref").is_some() {
            if !children(rule).is_empty() {
                return Err(format!("a `{keyword}` has both a ref and its own rules"));
            }
            return self.definition(rule).map(|_definition| ());
        }
        let Some((_, allowed)) = KEYWORDS.iter().find(|(name, _)| *name == keyword) else {
            return Ok(());
        };
        if ["node", "prop"].contains(&keyword) && argument(rule).is_none() {
            return Err(format!("a `{keyword}` has no name"));
        }
        for child in children(rule) {
            let name = child.name().value();
            if !allowed.contains(&name) {
                return Err(format!("`{name}` in a `{keyword}` is not implemented"));
            }
            let value = child.get(0);
            let well_formed = match name {
                "min" | "max" | ">=" | "<=" => value.is_some_and(KdlValue::is_integer),
                "required" => value.is_some_and(KdlValue::is_bool),
                "type" => value
                    .and_then(KdlValue::as_string)
                    .is_some_and(|name| ["string", "number", "boolean"].contains(&name)),
                _ => true,
            };
            if !well_formed {
                return Err(format!("`{name}` in a `{keyword}` has no proper value"));
            }
            self.check_keywords(child)?;
        }
        Ok(())
    }

    /// The definition the `ref` of `rule` names.
    fn definition(&self, rule: &KdlNode) -> Result<&KdlNode, String> {
        let query = rule
            .get("ref")
            .and_then(KdlValue::as_string)
            .unwrap_or_default();
        let id = query
            .strip_prefix("[id=\"")
            .and_then(|query| query.strip_suffix("\"]"));
        rules(&self.document.nodes()[0], "definitions")
            .flat_map(children)
            .find(|definition| {
                id.is_some()
                    && definition.name() == rule.name()
                    && definition.get("id").and_then(KdlValue::as_string) == id
            })
            .ok_or_else(|| format!("no {} is defined as `{query}`", rule.name().value()))
    }

    /// `rule`, or the definition it refers to.
    fn resolved<'a>(&'a self, rule: &'a KdlNode) -> &'a KdlNode {
        if rule.get("ref").is_some() {
            self.definition(rule).expect("checked by Schema::parse")
        } else {
            rule
        }
    }

    /// Check the `nodes` at `place` against the `node` rules in `holder`.
    fn check_nodes(
        &self,
        holder: &KdlNode,
        nodes: &[KdlNode],
        place: &str,
        violations: &mut Vec<String>,
    ) {
        let node_rules: Vec<&KdlNode> = rules(holder, "node")
            .map(|rule| self.resolved(rule))
            .collect();
        for rule in &node_rules {
            let name = argument(rule).unwrap_or_default();
            let count = nodes
                .iter()
                .filter(|node| node.name().value() == name)
                .count();
            check_count(rule, count, &format!("{place}: `{name}` nodes"), violations);
        }
        for node in nodes {
            let name = node.name().value();
            match node_rules.iter().find(|rule| argument(rule) == Some(name)) {
                Some(rule) => self.check_node(rule, node, place, violations),
                None => violations.push(format!("{place}: `{name}` is not allowed here")),
            }
        }
    }

    /// Check `node`, at `place`, against its `rule`.
    fn check_node(
        &self,
        rule: &KdlNode,
        node: &KdlNode,
        place: &str,
        violations: &mut Vec<String>,
    ) {
        let name = node.name().value();
        let label = argument(node).map_or_else(
            || format!("{place}: `{name}`"),
            |argument| format!("{place}: `{name} {argument:?}`"),
        );

        let values: Vec<&KdlValue> = node
            .entries()
            .iter()
            .filter(|entry| entry.name().is_none())
            .map(kdl::KdlEntry::value)
            .collect();
        match rules(rule, "value").next() {
            Some(value_rule) => {
                let value_rule = self.resolved(value_rule);
                check_count(
                    value_rule,
                    values.len(),
                    &format!("{label}: values"),
                    violations,
                );
                for value in values {
                    check_value(value_rule, value, &label, violations);
                }
            }
            None if !values.is_empty() => violations.push(format!("{label}: takes no values")),
            None => {}
        }

        for prop_rule in rules(rule, "prop") {
            let key = argument(prop_rule).unwrap_or_default();
            let required = setting(prop_rule, "required").and_then(KdlValue::as_bool);
            if required == Some(true) && node.get(key).is_none() {
                violations.push(format!("{label}: needs the property `{key}`"));
            }
        }
        for entry in node.entries() {
            let Some(key) = entry.name().map(kdl::KdlIdentifier::value) else {
                continue;
            };
            match rules(rule, "prop").find(|prop_rule| argument(prop_rule) == Some(key)) {
                Some(prop_rule) => {
                    check_value(
                        prop_rule,
                        entry.value(),
                        &format!("{label}: `{key}`"),
                        violations,
                    );
                }
                None => violations.push(format!("{label}: has no property `{key}`")),
            }
        }

        match rules(rule, "children").next() {
            // Checked even when the node has none, for the required ones.
            Some(children_rule) => {
                self.check_nodes(children_rule, children(node), &label, violations);
            }
            None if !children(node).is_empty() => {
                violations.push(format!("{label}: takes no children"));
            }
            None => {}
        }
    }
}

/// The children of `node`, none without a block.
fn children(node: &KdlNode) -> &[KdlNode] {
    node.children().map_or(&[], KdlDocument::nodes)
}

/// The children of `holder` named `keyword`.
fn rules<'a>(holder: &'a KdlNode, keyword: &'a str) -> impl Iterator<Item = &'a KdlNode> {
    children(holder)
        .iter()
        .filter(move |child| child.name().value() == keyword)
}

/// The first argument of `node`, if it is a string.
fn argument(node: &KdlNode) -> Option<&str> {
    node.get(0).and_then(KdlValue::as_string)
}

/// The value of the `keyword` set in `rule`, if set.
fn setting<'a>(rule: &'a KdlNode, keyword: &'a str) -> Option<&'a KdlValue> {
    rules(rule, keyword).next().and_then(|child| child.get(0))
}

/// Check a `count` of `what` against the `min` and `max` of `rule`.
fn check_count(rule: &KdlNode, count: usize, what: &str, violations: &mut Vec<String>) {
    let bound = |keyword| setting(rule, keyword).and_then(KdlValue::as_integer);
    let count = i128::try_from(count).unwrap_or(i128::MAX);
    if let Some(min) = bound("min").filter(|&min| count < min) {
        violations.push(format!("{what}: {count}, at least {min} needed"));
    }
    if let Some(max) = bound("max").filter(|&max| count > max) {
        violations.push(format!("{what}: {count}, at most {max} allowed"));
    }
}

/// Check `value`, of `what`, against the validations of `rule`.
fn check_value(rule: &KdlNode, value: &KdlValue, what: &str, violations: &mut Vec<String>) {
    if let Some(expected) = setting(rule, "type").and_then(KdlValue::as_string) {
        let matches = match expected {
            "string" => value.is_string(),
            "boolean" => value.is_bool(),
            _ => value.is_integer() || value.is_float(),
        };
        if !matches {
            violations.push(format!("{what}: {value} is not a {expected}"));
            return;
        }
    }
    for (keyword, holds) in [
        (">=", i128::ge as fn(&i128, &i128) -> bool),
        ("<=", i128::le),
    ] {
        if let Some(bound) = setting(rule, keyword).and_then(KdlValue::as_integer)
            && !value
                .as_integer()
                .is_some_and(|number| holds(&number, &bound))
        {
            violations.push(format!(
                "{what}: {value} is not an integer {keyword} {bound}"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use {super::Schema, kdl::KdlDocument};

    const SCHEMA: &str = r#"
        document {
            node disk {
                min 1
                max 2
                value ref="[id=\"text\"]"
                prop file { required #true; type string }
                children {
                    node size { min 1; value { type number; min 1; max 1; ">=" 2; "<=" 8 } }
                    node active { value { type boolean; min 1 } }
                }
            }
            node bare
            definitions { value id=text { type string; min 1; max 1 } }
        }
    "#;

    fn violations(text: &str) -> Vec<String> {
        Schema::parse(SCHEMA)
            .unwrap()
            .violations(&KdlDocument::parse_v2(text).unwrap())
    }

    #[test]
    fn a_document_that_follows_the_schema_has_no_violations() {
        assert!(violations("disk a file=b { size 2; active #true }").is_empty());
        assert!(violations("bare; disk a file=b { size 8 }").is_empty());
    }

    #[test]
    fn each_mistake_is_reported() {
        for (text, expected) in [
            ("", "`disk` nodes: 0, at least 1 needed"),
            (
                "disk a file=b { size 2 }; disk b file=b { size 2 }; disk c file=b { size 2 }",
                "`disk` nodes: 3, at most 2 allowed",
            ),
            (
                "disk a file=b { size 2 }; tape t",
                "`tape` is not allowed here",
            ),
            (
                "disk a file=b { size 2; colour red }",
                "`colour` is not allowed here",
            ),
            ("disk file=b { size 2 }", "values: 0, at least 1 needed"),
            ("disk a b file=b { size 2 }", "values: 2, at most 1 allowed"),
            ("disk 1 file=b { size 2 }", "1 is not a string"),
            ("disk a { size 2 }", "needs the property `file`"),
            ("disk a file=1 { size 2 }", "1 is not a string"),
            ("disk a file=b x=1 { size 2 }", "has no property `x`"),
            ("disk a file=b", "`size` nodes: 0, at least 1 needed"),
            ("disk a file=b { size 1 }", "1 is not an integer >= 2"),
            ("disk a file=b { size 9 }", "9 is not an integer <= 8"),
            ("disk a file=b { size 2.5 }", "2.5 is not an integer >= 2"),
            ("disk a file=b { size two }", "two is not a number"),
            (
                "disk a file=b { size 2; active yes }",
                "yes is not a boolean",
            ),
            ("bare 1; disk a file=b { size 2 }", "takes no values"),
            ("bare { x }; disk a file=b { size 2 }", "takes no children"),
        ] {
            let violations = violations(text);
            assert!(
                violations
                    .iter()
                    .any(|violation| violation.contains(expected)),
                "{text}: {violations:?}"
            );
        }
    }

    #[test]
    fn a_schema_beyond_the_validator_is_refused() {
        for (schema, expected) in [
            ("document { tag x }", "`tag` in a `document`"),
            (
                "document { node a { value { pattern x } } }",
                "`pattern` in a `value`",
            ),
            ("document { node a { max many } }", "no proper value"),
            (
                "document { node a { value { type date } } }",
                "no proper value",
            ),
            ("document { node { max 1 } }", "has no name"),
            (
                r#"document { node a { value ref="[id=\"none\"]" } }"#,
                "no value is defined",
            ),
            (
                r#"document { node a { value ref="[id=\"t\"]" { min 1 } }; definitions { value id=t { min 1 } } }"#,
                "both a ref and its own rules",
            ),
            ("node a", "one `document` node"),
        ] {
            let error = Schema::parse(schema).unwrap_err();
            assert!(error.contains(expected), "{schema}: {error}");
        }
    }
}
