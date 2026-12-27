//! Convert Mule XML to an ordered tree without resolving schemas or executing expressions.
use crate::{ai::Config, files::FILE};
use anyhow::{Result, ensure};
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

const CORE: &str = "http://www.mulesoft.org/schema/mule/core";
const MASK: &str = "[redacted]";
// Secure-property references can occur on ordinary fields such as principal.
static SECURE_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\$\{[^{}]*(?:secret|secure|password|token|api[_-]?key)\s*:").unwrap()
});
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)password|passwd|passphrase|secret|credential|authorization|(?:api|private|consumer|access|secure(?:file)?)[._-]?key|token$").unwrap()
});

struct Projection<'a> {
    source: &'a str,
    config: &'a Config,
    newlines: Vec<usize>,
    namespace_budget: usize,
}
impl Projection<'_> {
    fn element(&mut self, node: Node, depth: usize, masked: bool) -> Result<Value> {
        ensure!(depth <= 40, "Mule XML 嵌套超过 40 层");
        let start = node.range().start;
        let local = node.tag_name().name();
        let namespace = node.tag_name().namespace().unwrap_or("");
        // A single namespace URI can be repeated by thousands of descendants.
        ensure!(
            namespace.len() <= self.namespace_budget,
            "Mule XML 命名空间超额"
        );
        self.namespace_budget -= namespace.len();
        let tag = self.source[start + 1..]
            .split([' ', '\n', '\t', '\r', '/', '>'])
            .next()
            .unwrap_or_default();
        let line = 1 + self.newlines.partition_point(|&i| i < start);
        let masked = masked || CREDENTIAL.is_match(local);
        // A flow named "refresh-token" is an identifier, not a secret container.
        let named_secret = !matches!(local, "flow" | "sub-flow" | "flow-ref")
            && ["name", "key", "variableName"]
                .iter()
                .filter_map(|&k| node.attribute(k))
                .any(|v| CREDENTIAL.is_match(v));
        let mut attrs = Map::new();
        for attr in node.attributes() {
            let key = &self.source[attr.range_qname()];
            let hide = masked
                || CREDENTIAL.is_match(attr.name())
                || SECURE_REFERENCE.is_match(attr.value())
                || (named_secret && !matches!(attr.name(), "name" | "key" | "variableName"));
            let value = if hide { MASK } else { attr.value() };
            self.config.scan(value);
            attrs.insert(key.into(), Value::String(value.into()));
        }
        let mut text = String::new();
        let mut children = Vec::new();
        for child in node.children() {
            if child.is_element() {
                children.push(self.element(child, depth + 1, masked || named_secret)?);
            } else if child.is_text() {
                text.push_str(child.text().unwrap_or(""));
            }
        }
        if text.trim().is_empty() {
            text.clear();
        } else if masked || named_secret || SECURE_REFERENCE.is_match(&text) {
            text = MASK.into();
        }
        self.config.scan(&text);
        let mut result =
            json!({"tag":tag,"localName":local,"namespace":namespace,"line":line,"text":text});
        result["attributes"] = Value::Object(attrs);
        result["children"] = Value::Array(children);
        Ok(result)
    }
}

pub fn parse(source: &str, config: &Config) -> Result<Value> {
    ensure!(source.len() <= FILE as usize, "Mule XML 超过 1 MiB");
    let document = Document::parse_with_options(
        source,
        ParsingOptions {
            allow_dtd: false,
            entity_resolver: None,
            nodes_limit: 32768,
        },
    )
    .map_err(|e| anyhow::anyhow!("Mule XML 无效、含 DTD 或节点超额（第 {} 行）", e.pos().row))?;
    let root = document.root_element();
    ensure!(
        root.tag_name().name() == "mule"
            && matches!(root.tag_name().namespace(), None | Some(CORE)),
        "需要 Mule 核心命名空间的 mule 根元素"
    );
    let value = Projection {
        source,
        config,
        newlines: source.match_indices('\n').map(|(i, _)| i).collect(),
        namespace_budget: FILE as usize,
    }
    .element(root, 0, false)?;
    let encoded = value.to_string();
    ensure!(
        encoded.len() <= FILE as usize,
        "Mule XML 解析结果超过 1 MiB"
    );
    config.scan(&encoded);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_structure_and_masks_credentials() {
        let xml = r#"<mule xmlns="http://www.mulesoft.org/schema/mule/core" xmlns:x="urn:example" xmlns:doc="urn:doc">
  <flow name="A" doc:name="A &amp; B"><x:query><![CDATA[#[a < b]]]></x:query><x:query>second</x:query></flow>
  <x:connection principal="${secret::hidden}" clientSecret="hidden" password="hidden" consumerKey="hidden"/>
  <global-property name="db.password" value="hidden"/>
  <x:secret><value>hidden</value></x:secret>
</mule>"#;
        let doc = parse(xml, &Config::default()).unwrap();
        let flow = &doc["children"][0];
        assert_eq!(flow["attributes"]["doc:name"], "A & B");
        assert_eq!(flow["line"], 2);
        let query = &flow["children"][0];
        assert_eq!(query["tag"], "x:query");
        assert_eq!(query["namespace"], "urn:example");
        assert_eq!(query["text"], "#[a < b]");
        assert_eq!(flow["children"][1]["text"], "second");
        assert_eq!(doc["children"][1]["attributes"]["password"], MASK);
        assert!(!doc.to_string().contains("hidden"));
    }

    #[test]
    fn flow_identifiers_do_not_hide_their_children() {
        let tree = parse(
            "<mule><flow name='refresh-token'><flow-ref name='fetch'/></flow></mule>",
            &Config::default(),
        )
        .unwrap();
        assert_eq!(
            tree["children"][0]["children"][0]["attributes"]["name"],
            "fetch"
        );
    }

    #[test]
    fn warns_once_for_sensitive_text_and_attributes_without_rejecting_xml() {
        let mut config = Config::default();
        let (tx, rx) = std::sync::mpsc::channel();
        config.log_warnings_to(tx);
        let doc = parse(
            "<mule><flow name='main'><x value='Bearer&#32;hidden'>Bearer hidden</x></flow></mule>",
            &config,
        )
        .unwrap();
        assert_eq!(doc["children"][0]["attributes"]["name"], "main");
        assert!(
            matches!(rx.try_recv(), Ok(crate::app::Event::Info(s)) if s.contains("警告") && !s.contains("hidden"))
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn rejects_wrong_roots_entities_or_deep_input() {
        let c = Config::default();
        for xml in [
            "<project/>",
            "<mule xmlns='urn:other'/>",
            "<mule>",
            "<!DOCTYPE mule><mule/>",
        ] {
            assert!(parse(xml, &c).is_err());
        }
        assert!(
            parse(
                &format!("<mule>{}{}</mule>", "<x>".repeat(41), "</x>".repeat(41)),
                &c
            )
            .is_err()
        );
    }
}
