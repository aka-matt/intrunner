use crate::{app::Task, files::FILE};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
type Files = BTreeMap<String, String>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    #[serde(default = "empty_args", skip_serializing_if = "is_empty_args")]
    args: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    calls: Vec<MockCall>,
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
fn is_empty_args(v: &Value) -> bool {
    v.as_object().is_some_and(|m| m.is_empty())
}
fn empty_args() -> Value {
    json!({})
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockCall {
    op: String,
    args: Vec<Value>,
    result: Value,
}
#[derive(Default)]
pub struct Mock {
    limits: crate::limits::Limits,
    calls: VecDeque<MockCall>,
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
            "scripts.run" | "scripts.info" | "scripts.list" => {
                let call = self.calls.pop_front().context("缺少模拟脚本调用")?;
                ensure!(call.op == op && call.args == args, "模拟脚本调用或参数不符");
                Ok(call.result)
            }
            "read" | "yamlKeys" | "pomInfo" => {
                let p = path(arg(0)?)?;
                let text = self
                    .writes
                    .get(p)
                    .or_else(|| self.files.get(p))
                    .context("缺少模拟文件")?;
                ensure!(text.len() <= self.limits.file_bytes(), "测试读取超额");
                if op == "pomInfo" {
                    return crate::pom::info(text);
                }
                if op == "yamlKeys" {
                    return Ok(json!(crate::yaml::keys(text)?));
                }
                Ok(json!(text))
            }
            "list" | "entries" => {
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
                if op == "entries" {
                    return Ok(Value::Array(names.into_iter().map(|name|{
                        let key=format!("{prefix}{name}");
                        json!({"name":name,"dir":!self.files.contains_key(&key)&&!self.writes.contains_key(&key)})
                    }).collect()));
                }
                Ok(json!(names))
            }
            "write" => {
                let p = path(arg(0)?)?;
                let text = arg(1)?;
                ensure!(text.len() <= self.limits.file_bytes(), "测试写入超额");
                if let Some(old) = self.writes.get(p).or_else(|| self.files.get(p)) {
                    ensure!(old.len() <= self.limits.file_bytes(), "测试读取超额");
                }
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
fn mismatch_line(expected: &str, actual: &str) -> Option<usize> {
    if expected == actual {
        return None;
    }
    let same = expected
        .bytes()
        .zip(actual.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    Some(
        1 + expected.as_bytes()[..same]
            .iter()
            .filter(|b| **b == b'\n')
            .count(),
    )
}

#[test]
fn reports_first_difference_without_contents() {
    assert_eq!(mismatch_line("a\nb", "a\nb"), None);
    assert_eq!(mismatch_line("a\n文本", "a\n文字"), Some(2));
    assert_eq!(mismatch_line("a\n", "a"), Some(1));
    assert_eq!(mismatch_line("a\n", "a\nb"), Some(2));
}
// Only bounded, screened mock excerpts may leave the test phase.
fn excerpts(expected: Option<&str>, actual: Option<&str>) -> Value {
    let common = expected
        .unwrap_or_default()
        .chars()
        .zip(actual.unwrap_or_default().chars())
        .take_while(|(a, b)| a == b)
        .count();
    let start = common.saturating_sub(120);
    let part = |s: &str| s.chars().skip(start).take(320).collect::<String>();
    json!({"expected":expected.map(part),"actual":actual.map(part),"column":common+1,"excerpt_start":start+1})
}

fn difference(case: &Case, m: &Mock) -> Value {
    if !m.inputs.is_empty() {
        return json!({"unused_inputs":m.inputs.len()});
    }
    if m.result.as_ref() != Some(&case.expected) {
        let mut diff = excerpts(
            Some(&case.expected.to_string()),
            m.result.as_ref().map(Value::to_string).as_deref(),
        );
        diff["type"] = json!("return");
        return diff;
    }
    for (path, expected) in &case.writes {
        let Some(actual) = m.writes.get(path) else {
            return json!({"file":path,"type":"missing_file"});
        };
        if let Some(line) = mismatch_line(expected, actual) {
            let mut diff = excerpts(
                expected.split_inclusive('\n').nth(line - 1),
                actual.split_inclusive('\n').nth(line - 1),
            );
            diff["type"] = json!("file_content_mismatch");
            diff["file"] = json!(path);
            diff["line"] = json!(line);
            return diff;
        }
    }
    if let Some(path) = m.writes.keys().find(|p| !case.writes.contains_key(*p)) {
        return json!({"type":"extra_file","file":path});
    }
    let i = m
        .output
        .iter()
        .zip(&case.output)
        .take_while(|(a, b)| a == b)
        .count();
    let mut diff = excerpts(
        case.output.get(i).map(String::as_str),
        m.output.get(i).map(String::as_str),
    );
    diff["type"] = json!("print");
    diff["index"] = json!(i + 1);
    diff
}
#[test]
fn unicode_diff_is_centered_and_bounded() {
    let line = "字".repeat(700);
    let diff = excerpts(Some(&(line.clone() + "A")), Some(&(line + "B")));
    assert_eq!(diff["column"], 701);
    assert!(diff["actual"].as_str().unwrap().ends_with('B'));
    assert_eq!(diff["expected"].as_str().unwrap().chars().count(), 121);
}

#[derive(Serialize)]
pub struct Failure {
    case: usize,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    difference: Option<Value>,
}
pub fn run(task: &mut Task, source: &str, cases: &[Case]) -> Result<Vec<Failure>> {
    ensure!((1..=12).contains(&cases.len()), "需要 1–12 个测试用例");
    let data = serde_json::to_string(cases)?;
    ensure!(data.len() <= FILE as usize, "测试数据过大");
    task.settings.config.scan(&data)?;
    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        task.check()?;
        ensure!(
            !case.name.trim().is_empty() && case.name.len() <= 128,
            "测试名称无效"
        );
        for key in case.files.keys().chain(case.writes.keys()) {
            ensure!(path(key)? == key, "测试文件名需使用规范相对路径");
        }
        task.mock = Some(Mock {
            limits: task.settings.config.limits,
            files: case.files.clone(),
            inputs: case.inputs.clone().into(),
            calls: case.calls.clone().into(),
            ..Default::default()
        });
        let result = crate::runtime::run(task, source, &case.args).and_then(|value| {
            task.charge_output(&value.to_string())?;
            let mock = task.mock.as_mut().unwrap();
            ensure!(mock.calls.is_empty(), "模拟脚本调用未用完");
            mock.finish(value);
            Ok(())
        });
        let mock = task.mock.take().unwrap();
        task.check()?;
        let reason = match result {
            Err(e) => {
                task.info(format!("[FAIL] {:?} — {e}", case.name));
                let reason = match e.to_string().as_str() {
                    "缺少模拟文件" => "缺少模拟文件",
                    "缺少模拟目录" => "缺少模拟目录",
                    "模拟输入不足" => "io.ask 次数超出输入数量",
                    "解释器预算耗尽" => "解释器预算耗尽",
                    "测试禁止网络、AI 和未知调用" => "测试禁止网络、AI 和未知调用",
                    _ => "执行失败，请检查语法、JS 兼容性和宿主接口参数",
                };
                failures.push(Failure {
                    case: index + 1,
                    reason,
                    difference: None,
                });
                continue;
            }
            Ok(()) if !mock.inputs.is_empty() => "模拟输入未用完",
            Ok(()) if mock.result.as_ref() != Some(&case.expected) => "返回值不符",
            Ok(()) if mock.writes.keys().ne(case.writes.keys()) => "写入文件名或数量不符",
            Ok(()) if mock.writes != case.writes => "写入内容不符",
            Ok(()) if mock.output != case.output => "打印输出不符",
            Ok(()) => {
                task.info(format!("[PASS] {:?}", case.name));
                continue;
            }
        };
        if let Some(value) = &mock.result {
            task.settings.config.scan(&value.to_string())?;
        }
        let diff = difference(case, &mock);
        task.settings.config.scan(&diff.to_string())?;
        task.info(format!("[FAIL] {:?} — {reason} {diff}", case.name));
        failures.push(Failure {
            case: index + 1,
            reason,
            difference: Some(diff),
        });
    }
    task.info(format!(
        "测试通过 {}/{}",
        cases.len() - failures.len(),
        cases.len()
    ));
    Ok(failures)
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
