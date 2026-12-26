use crate::files::FILE;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Value, json};
use std::sync::LazyLock;

static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    "(?i)password|passwd|passphrase|secret|token|credential|authorization|(?:api|private|access|secure)[._-]?key"
).unwrap()
});

fn scalar(node: Node) -> Result<String> {
    ensure!(
        !node.children().any(|n| n.is_element()),
        "POM 标量字段中包含子元素"
    );
    Ok(node
        .children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect::<String>()
        .trim()
        .into())
}
fn child<'a, 'b>(node: Node<'a, 'b>, name: &str) -> Result<Option<Node<'a, 'b>>> {
    let mut ns = node.children().filter(|n| {
        n.is_element()
            && n.tag_name().name() == name
            && n.tag_name().namespace() == node.tag_name().namespace()
    });
    let first = ns.next();
    ensure!(ns.next().is_none(), "POM 结构字段重复");
    Ok(first)
}
fn field(node: Node, name: &str) -> Result<String> {
    Ok(child(node, name)?
        .map(scalar)
        .transpose()?
        .unwrap_or_default())
}
fn pair(key: &str, value: String) -> Value {
    let value = if SENSITIVE.is_match(key) {
        "[redacted]".into()
    } else {
        value
    };
    json!({"key":key,"value":value})
}
fn properties(node: Node) -> Result<Vec<Value>> {
    let mut out = vec![];
    if let Some(props) = child(node, "properties")? {
        for prop in props.children().filter(Node::is_element) {
            out.push(pair(prop.tag_name().name(), scalar(prop)?));
        }
    }
    Ok(out)
}
fn flatten(
    n: Node,
    path: String,
    depth: u8,
    out: &mut Vec<Value>,
    remaining: &mut usize,
) -> Result<()> {
    ensure!(
        depth < 48 && path.len() <= 2048 && path.len() <= *remaining,
        "profile 配置过深或过大"
    );
    *remaining -= path.len();
    if SENSITIVE.is_match(&path) {
        out.push(pair(&path, String::new()));
        return Ok(());
    }
    for attr in n.attributes() {
        let key = format!("{path}/@{}", attr.name());
        ensure!(key.len() <= *remaining, "profile 配置过大");
        *remaining -= key.len();
        out.push(pair(&key, attr.value().into()));
    }
    if !n.children().any(|c| c.is_element()) {
        out.push(pair(&path, scalar(n)?));
    } else {
        let mut counts = std::collections::BTreeMap::new();
        for c in n.children().filter(Node::is_element) {
            let name = c.tag_name().name();
            let count = counts.entry(name).or_insert(0);
            *count += 1;
            let key = if *count == 1 {
                format!("{path}/{name}")
            } else {
                format!("{path}/{name}[{count}]")
            };
            flatten(c, key, depth + 1, out, remaining)?;
        }
    }
    Ok(())
}
pub fn info(text: &str) -> Result<Value> {
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 32768,
            allow_dtd: false,
            entity_resolver: None,
        },
    )
    .map_err(|_| anyhow::anyhow!("POM XML 无效、含 DTD 或节点超额"))?;
    let root = doc.root_element();
    ensure!(
        root.tag_name().name() == "project",
        "需要 Maven project 根元素"
    );
    let artifact = field(root, "artifactId")?;
    let mut version = field(root, "version")?;
    let mut inherited = false;
    if version.is_empty()
        && let Some(parent) = child(root, "parent")?
    {
        version = field(parent, "version")?;
        inherited = !version.is_empty();
    }
    let mut profiles = vec![];
    let mut remaining = FILE as usize;
    if let Some(container) = child(root, "profiles")? {
        for p in container.children().filter(Node::is_element) {
            ensure!(
                p.tag_name().name() == "profile"
                    && p.tag_name().namespace() == root.tag_name().namespace(),
                "profiles 含未知元素"
            );
            let mut settings = vec![];
            for n in p.children().filter(Node::is_element) {
                let name = n.tag_name().name();
                if !matches!(name, "id" | "properties") {
                    flatten(n, name.into(), 0, &mut settings, &mut remaining)?;
                }
            }
            profiles
                .push(json!({"id":field(p,"id")?,"properties":properties(p)?,"settings":settings}));
        }
    }
    let mut build_refs = std::collections::BTreeSet::new();
    if let Some(build) = child(root, "build")? {
        let reference = Regex::new(r"\$\{([^{}]+)\}")?;
        for text in build
            .descendants()
            .filter(Node::is_text)
            .filter_map(|n| n.text())
        {
            for capture in reference.captures_iter(text) {
                build_refs.insert(capture[1].to_owned());
            }
        }
    }
    let result = json!({"buildRefs":build_refs,"artifactId":artifact,"version":version,"inherited":inherited,"properties":properties(root)?,"profiles":profiles});
    ensure!(
        serde_json::to_vec(&result).context("POM 编码失败")?.len() <= FILE as usize,
        "POM 摘要超额"
    );
    Ok(result)
}

#[test]
fn pom_scope_and_redaction() {
    let v=info(r#"<project xmlns="urn:maven"><parent><artifactId>wrong</artifactId><version>1</version></parent><artifactId>app</artifactId><properties><artifactId>A&amp;B</artifactId><client.secret>hidden</client.secret></properties><profiles><profile><id>dev</id><activation><activeByDefault>true</activeByDefault></activation><build><plugin>x</plugin><plugin>y</plugin></build></profile></profiles></project>"#).unwrap();
    let refs =
        info(r#"<project><build><x>${used}</x><!-- ${ignored} --></build></project>"#).unwrap();
    assert_eq!(refs["buildRefs"], json!(["used"]));
    assert_eq!(v["artifactId"], "app");
    assert_eq!(v["version"], "1");
    assert_eq!(v["inherited"], true);
    assert_eq!(v["properties"][0]["value"], "A&B");
    assert!(!v.to_string().contains("hidden"));
    assert_eq!(v["profiles"][0]["settings"][2]["key"], "build/plugin[2]");
    for s in [
        "<invalid/>",
        "<project>",
        "<!DOCTYPE project><project/>",
        "<project><version>1</version><version>2</version></project>",
    ] {
        assert!(info(s).is_err());
    }
}
