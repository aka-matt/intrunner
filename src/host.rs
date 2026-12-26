use crate::{ai, app::Task, files::FILE};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub fn handle(task: &mut Task, op: &str, args: &[Value]) -> Result<Value> {
    task.check()?;
    let string = |i: usize| {
        args.get(i)
            .and_then(Value::as_str)
            .context("参数必须为字符串")
    };
    ensure!(
        args.len()
            == match op {
                "usage" => 0,
                "write" => 2,
                _ => 1,
            },
        "参数数量无效"
    );
    for v in args {
        if let Some(s) = v.as_str() {
            task.settings.config.scan(s)?;
        }
    }
    if op != "usage"
        && let Some(mock) = task.mock.as_mut()
    {
        if op == "print" {
            task.output += string(0)?.len();
            ensure!(task.output <= 256 * 1024, "测试输出超额");
        }
        return mock.handle(op, args);
    }
    match op {
        "entries" => {
            task.private = true;
            let mut entries = vec![];
            for (name, dir) in task.fs.entries(string(0)?)? {
                task.settings.config.scan(&name)?;
                entries.push(json!({"name":name,"dir":dir}));
            }
            return Ok(Value::Array(entries));
        }
        "list" => {
            task.private = true;
            let names = task.fs.list(string(0)?)?;
            for n in &names {
                task.settings.config.scan(n)?;
            }
            return Ok(json!(names));
        }
        "read" | "yamlKeys" | "pomInfo" => {
            task.private = true;
            let text = task.fs.read(string(0)?)?;
            task.settings.config.scan(&text)?;
            if op == "pomInfo" {
                let info = crate::pom::info(&text)?;
                task.settings.config.scan(&info.to_string())?;
                return Ok(info);
            }
            if op == "yamlKeys" {
                let keys = crate::yaml::keys(&text)?;
                for k in &keys {
                    task.settings.config.scan(k)?;
                }
                return Ok(json!(keys));
            }
            return Ok(json!(text));
        }
        "write" => {
            // Even a create/overwrite result may disclose workspace state.
            task.private = true;
            let (path, text) = (string(0)?, string(1)?);
            ensure!(text.len() <= FILE as usize, "文件过大");
            let old = task.fs.snapshot(path)?;
            let before = if let Some((s, ..)) = &old {
                task.settings.config.scan(s)?;
                format!("覆盖 {path:?}\n- {s:?}")
            } else {
                format!("新建 {path:?}")
            };
            let preview = format!("{before}\n+ {text:?}\n确认写入？");
            task.settings.config.scan(&preview)?;
            task.approve(&preview)?;
            task.fs.write(path, &old, text, || task.check())?;
            task.written.push(path.into());
            task.info(format!("已写入 {path:?}"));
        }
        "ask" => {
            task.private = true;
            let p = string(0)?;
            ensure!(p.len() <= 4096, "输入提示过长");
            let value = task.prompt(&format!("[脚本提问，勿输入密钥] {p:?}"), false)?;
            task.settings.config.scan(&value)?;
            return Ok(json!(value));
        }
        "print" => task.output(format!("[脚本] {:?}", string(0)?))?,
        "usage" => {
            return Ok(
                json!({"elapsedMs":task.elapsed().as_millis(),"seconds":task.settings.seconds,"fuel":task.fuel,"fuelLimit":task.settings.fuel,"memory":task.memory,"memoryLimit":task.settings.memory,"outputBytes":task.output}),
            );
        }
        "net" => {
            return Ok(json!(ai::send(
                task,
                serde_json::from_value(args[0].clone()).context("网络参数无效")?,
                false
            )?));
        }
        "ai" => return Ok(json!(ai::chat(task, string(0)?, None)?)),
        _ => bail!("未知宿主请求"),
    }
    Ok(Value::Null)
}
