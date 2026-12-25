use crate::{app::Task, files::FILE};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
type Files = BTreeMap<String, String>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    name: String,
    #[serde(default)]
    files: Files,
    #[serde(default)]
    inputs: Vec<String>,
    expected: Value,
    #[serde(default)]
    writes: Files,
    #[serde(default)]
    output: Vec<String>,
}
#[derive(Default)]
pub struct Mock {
    files: Files,
    inputs: VecDeque<String>,
    writes: Files,
    output: Vec<String>,
    result: Option<Value>,
}
fn path(s: &str) -> Result<&str> {
    let s = s.strip_prefix("./").unwrap_or(s);
    ensure!(s.split('/').all(crate::files::allowed), "测试路径无效");
    Ok(s)
}
impl Mock {
    pub fn handle(&mut self, op: &str, args: &[Value]) -> Result<Value> {
        let arg = |i: usize| args.get(i).and_then(Value::as_str).context("测试参数错误");
        match op {
            "read" => {
                let p = path(arg(0)?)?;
                Ok(json!(
                    self.writes
                        .get(p)
                        .or_else(|| self.files.get(p))
                        .context("缺少模拟文件")?
                ))
            }
            "list" => {
                let dir = arg(0)?;
                let prefix = if dir == "." {
                    String::new()
                } else {
                    format!("{}/", path(dir)?)
                };
                let names: BTreeSet<_> = self
                    .files
                    .keys()
                    .chain(self.writes.keys())
                    .filter_map(|s| s.strip_prefix(&prefix)?.split('/').next())
                    .collect();
                ensure!(dir == "." || !names.is_empty(), "缺少模拟目录");
                Ok(json!(names))
            }
            "write" => {
                let p = path(arg(0)?)?;
                let text = arg(1)?;
                ensure!(text.len() <= FILE as usize, "测试写入超额");
                if let Some((parent, _)) = p.rsplit_once('/') {
                    ensure!(
                        self.files
                            .keys()
                            .any(|s| s.starts_with(&format!("{parent}/"))),
                        "缺少模拟父目录"
                    );
                }
                self.writes.insert(p.into(), text.into());
                ensure!(
                    self.writes.values().map(String::len).sum::<usize>() <= FILE as usize,
                    "测试写入总量超额"
                );
                Ok(Value::Null)
            }
            "ask" => {
                arg(0)?;
                Ok(json!(self.inputs.pop_front().context("模拟输入不足")?))
            }
            "print" => {
                self.output.push(arg(0)?.into());
                Ok(Value::Null)
            }
            _ => bail!("测试禁止网络、AI 和未知调用"),
        }
    }
    pub fn finish(&mut self, v: Value) {
        self.result = Some(v);
    }
}
pub fn run(task: &mut Task, source: &str, cases: &[Case]) -> Result<()> {
    ensure!((1..=12).contains(&cases.len()), "需要 1–12 个测试用例");
    let data = serde_json::to_string(cases)?;
    ensure!(data.len() <= FILE as usize, "测试数据过大");
    task.settings.config.scan(&data)?;
    let mut passed = 0;
    for case in cases {
        task.check()?;
        ensure!(
            !case.name.trim().is_empty() && case.name.len() <= 128,
            "测试名称无效"
        );
        for key in case.files.keys().chain(case.writes.keys()) {
            ensure!(path(key)? == key, "测试文件名需使用规范相对路径");
        }
        task.mock = Some(Mock {
            files: case.files.clone(),
            inputs: case.inputs.clone().into(),
            ..Default::default()
        });
        let result = crate::runtime::run(task, source);
        let mock = task.mock.take().unwrap();
        task.check()?;
        let verdict = result.and_then(|_| {
            ensure!(mock.inputs.is_empty(), "模拟输入未用完");
            ensure!(mock.result.as_ref() == Some(&case.expected), "返回值不符");
            ensure!(mock.writes == case.writes, "写入文件名或内容不符");
            ensure!(mock.output == case.output, "打印输出不符");
            Ok(())
        });
        match verdict {
            Ok(()) => {
                passed += 1;
                task.info(format!("[PASS] {:?}", case.name))
            }
            Err(e) => task.info(format!("[FAIL] {:?} — {e}", case.name)),
        }
    }
    task.info(format!("测试通过 {passed}/{}", cases.len()));
    ensure!(passed == cases.len(), "测试未全部通过，已停止");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mock_denies_external_effects_and_missing_inputs() {
        let mut mock = Mock::default();
        for op in ["net", "ai", "unknown"] {
            assert!(mock.handle(op, &[]).is_err());
        }
        assert!(mock.handle("ask", &[json!("name")]).is_err());
        assert!(mock.handle("read", &[json!("Cargo.toml")]).is_err());
        assert!(
            mock.handle("write", &[json!("../test"), json!("bad")])
                .is_err()
        );
    }
    #[test]
    fn mock_files_are_per_case() {
        let mut mock = Mock::default();
        mock.handle("write", &[json!("demo"), json!("ok")]).unwrap();
        assert_eq!(mock.handle("read", &[json!("demo")]).unwrap(), json!("ok"));
        assert_eq!(mock.handle("list", &[json!(".")]).unwrap(), json!(["demo"]));
        assert!(Mock::default().handle("read", &[json!("demo")]).is_err());
    }
}
