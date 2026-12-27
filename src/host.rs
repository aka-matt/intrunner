use crate::{ai, app::Task, files::FILE};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

pub fn handle(task: &mut Task, op: &str, args: &[Value], fuel: u64) -> Result<Value> {
    task.check()?;
    let limits = task.settings.config.limits;
    let string = |i: usize| {
        args.get(i)
            .and_then(Value::as_str)
            .context("参数必须为字符串")
    };
    ensure!(
        args.len()
            == match op {
                "usage" | "scripts.list" => 0,
                "scripts.run" if args.len() == 2 => 2,
                "write" => 2,
                _ => 1,
            },
        "参数数量无效"
    );
    for v in args {
        if let Some(s) = v.as_str() {
            task.settings.config.scan(s);
        }
    }
    if matches!(op, "scripts.info" | "scripts.run") {
        ensure!(crate::app::valid(string(0)?), "只能调用脚本库中的名称");
        task.settings.config.scan(&serde_json::to_string(args)?);
    }
    if matches!(op, "muleXml" | "yamlKeys") {
        let text = if let Some(mock) = task.mock.as_mut() {
            serde_json::from_value::<String>(mock.handle("read", args)?)?
        } else {
            task.private = true;
            task.fs.read(string(0)?)?
        };
        let config = &task.settings.config;
        if op == "muleXml" {
            return crate::mule::parse(&text, config);
        }
        // Only key paths cross into JS. Credentials in YAML values stay in the host.
        let keys = crate::yaml::keys(&text)?;
        for key in &keys {
            config.scan(key);
        }
        return Ok(json!(keys));
    }
    if op != "usage"
        && let Some(mock) = task.mock.as_mut()
    {
        if op == "print" {
            task.output += string(0)?.len();
            ensure!(task.output <= limits.output_bytes(), "测试输出超额");
        }
        return mock.handle(op, args);
    }
    match op {
        "scripts.list" => {
            task.private = true;
            let names = json!(task.settings.list()?);
            ensure!(names.to_string().len() <= FILE as usize, "脚本目录过大");
            return Ok(names);
        }
        "scripts.info" | "scripts.run" => {
            let name = string(0)?;
            ensure!(
                task.settings.list()?.iter().any(|n| n == name),
                "脚本不在库中"
            );
            let (child, changed) = task.settings.load(name)?;
            child.validate(&task.settings.config)?;
            if op == "scripts.info" {
                task.private = true;
                return Ok(
                    json!({"name":name,"version":1,"description":child.description,
                    "parameters":child.parameters,"returns":child.returns,"changed":changed}),
                );
            }
            ensure!(
                task.stack.len() < limits.max_script_depth,
                "脚本调用深度上限为 {} 层",
                limits.max_script_depth
            );
            ensure!(!task.stack.iter().any(|n| n == name), "禁止循环调用 {name}");
            let empty = json!({});
            let input = args.get(1).unwrap_or(&empty);
            let warning = if changed {
                "（源码摘要变化或无记录）"
            } else {
                ""
            };
            let review = format!(
                "子脚本 {name}{warning} · {}\n参数 {input}\n{}\n── 子脚本源码结束 ──",
                child.description, child.source
            );
            task.settings.config.scan(&review);
            if task.authoring {
                task.info(review);
                task.approve(crate::app::REVIEW)?;
            } else if changed {
                task.info(format!("子脚本 {name}{warning}"));
            }
            task.stack.push(name.to_owned());
            let memory = task.memory;
            let result = crate::runtime::invoke(task, &child.source, input);
            task.memory = memory;
            task.stack.pop();
            let value = result.map_err(|e| anyhow::anyhow!("子脚本 {name} 执行失败，{e}"))?;
            task.charge_output(&value.to_string())?;
            return Ok(value);
        }
        "entries" => {
            task.private = true;
            let mut entries = vec![];
            for (name, dir) in task.fs.entries(string(0)?)? {
                task.settings.config.scan(&name);
                entries.push(json!({"name":name,"dir":dir}));
            }
            return Ok(Value::Array(entries));
        }
        "list" => {
            task.private = true;
            let names = task.fs.list(string(0)?)?;
            for n in &names {
                task.settings.config.scan(n);
            }
            return Ok(json!(names));
        }
        "read" | "pomInfo" => {
            task.private = true;
            let text = task.fs.read(string(0)?)?;
            task.settings.config.scan(&text);
            if op == "pomInfo" {
                let info = crate::pom::info(&text)?;
                task.settings.config.scan(&info.to_string());
                return Ok(info);
            }
            return Ok(json!(text));
        }
        "write" => {
            // Even a create/overwrite result may disclose workspace state.
            task.private = true;
            let (path, text) = (string(0)?, string(1)?);
            ensure!(text.len() <= limits.file_bytes(), "文件过大");
            let old = task.fs.snapshot(path)?;
            let before = if let Some((s, ..)) = &old {
                task.settings.config.scan(s);
                format!("覆盖 {path:?}\n- {s:?}")
            } else {
                format!("新建 {path:?}")
            };
            let preview = format!("{before}\n+ {text:?}\n确认写入？");
            task.settings.config.scan(&preview);
            if task.settings.config.is_sensitive(&preview) {
                task.approve(&format!(
                    "{}\n预览已脱敏，确认写入原始内容？",
                    task.settings.config.clean(path)
                ))?;
            } else {
                task.approve(&preview)?;
            }
            task.fs.write(path, &old, text, || task.check())?;
            task.written.push(path.into());
            task.info(format!("已写入 {path:?}"));
        }
        "ask" => {
            task.private = true;
            let p = string(0)?;
            ensure!(p.len() <= 4096, "输入提示过长");
            let value = task.prompt(&format!("[脚本提问，勿输入密钥] {p:?}"), false)?;
            task.settings.config.scan(&value);
            return Ok(json!(value));
        }
        "print" => {
            let line = format!(
                "[脚本 {}] {:?}",
                task.stack.last().map(String::as_str).unwrap_or(""),
                string(0)?
            );
            task.charge_output(&line)?;
            task.info(line);
        }
        "usage" => {
            return Ok(
                json!({"elapsedMs":task.elapsed().as_millis(),"seconds":task.settings.config.limits.seconds,"fuel":fuel,"fuelLimit":task.settings.config.limits.fuel,"totalFuel":task.fuel,"totalFuelLimit":task.total_fuel_limit(),"invocations":task.invocations,"memory":task.memory,"memoryLimit":task.settings.config.limits.memory_bytes(),"outputBytes":task.output,"outputLimit":limits.output_bytes(),"fileLimit":limits.file_bytes(),"hostCalls":task.calls,"hostCallLimit":limits.max_host_calls,"scriptDepthLimit":limits.max_script_depth}),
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
