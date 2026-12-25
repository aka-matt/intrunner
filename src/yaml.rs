use crate::files::FILE;
use anyhow::{Result, ensure};
use serde_yaml_ng::Value;

pub fn keys(text: &str) -> Result<Vec<String>> {
    let root: Value = serde_yaml_ng::from_str(text)
        .map_err(|_| anyhow::anyhow!("YAML 解析失败，请检查语法或重复键"))?;
    ensure!(root.is_mapping() || root.is_null(), "YAML 根节点必须是映射");
    let mut output = Vec::new();
    fn visit(
        v: &Value,
        prefix: &str,
        depth: usize,
        left: &mut usize,
        out: &mut Vec<String>,
    ) -> Result<()> {
        ensure!(depth <= 64, "YAML 嵌套过深");
        if let Value::Mapping(map) = v
            && !map.is_empty()
        {
            for (k, v) in map {
                let key = match k {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => anyhow::bail!("不支持复杂 YAML 键"),
                };
                ensure!(
                    !key.is_empty() && !key.chars().any(char::is_control) && key != "<<",
                    "无效或不支持的 YAML 键"
                );
                let escaped = key.replace('\\', "\\\\").replace('.', "\\.");
                let path = if prefix.is_empty() {
                    escaped
                } else {
                    format!("{prefix}.{escaped}")
                };
                ensure!(path.len() <= 4096, "YAML 键过长");
                visit(v, &path, depth + 1, left, out)?;
            }
        } else if !prefix.is_empty() {
            ensure!(out.len() < 16384 && prefix.len() <= *left, "YAML 键超额");
            *left -= prefix.len();
            out.push(prefix.to_owned());
        }
        Ok(())
    }
    let mut left = FILE as usize;
    visit(&root, "", 0, &mut left, &mut output)?;
    output.sort();
    Ok(output)
}

#[test]
fn nested_keys_only() {
    assert_eq!(
        keys("a:\n  b: null\na.b: [1, 2]\nc: {}").unwrap(),
        ["a.b", "a\\.b", "c"]
    );
    assert!(keys("a: 1\na: 2").is_err());
    assert!(keys("a: [").is_err());
    assert!(keys("").unwrap().is_empty());
}
