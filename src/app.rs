use crate::{
    Command,
    ai::{Config, Script},
    files::{FILE, Workspace},
    runtime,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

pub fn private_dir() -> Result<PathBuf> {
    init_dir(std::env::current_exe()?.with_file_name("data"))
        .context("无法打开主程序旁的 data 目录")
}
pub fn library_dir() -> Result<PathBuf> {
    init_dir(std::env::current_exe()?.with_file_name("scripts"))
        .context("无法打开主程序旁的 scripts 目录")
}
pub(crate) fn init_dir(path: PathBuf) -> Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if !path.exists() {
        builder.create(&path)?;
    }
    let m = path.symlink_metadata()?;
    ensure!(m.is_dir(), "私有目录无效");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            m.mode() & 0o077 == 0 && m.uid() == unsafe { libc::geteuid() },
            "请检查目录属主与权限 (0700)"
        );
    }
    path.canonicalize().map_err(Into::into)
}
#[derive(Clone)]
pub struct Settings {
    pub dir: PathBuf,
    pub library: PathBuf,
    pub root: PathBuf,
    pub config: Config,
}
pub fn valid(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    sha256: String,
    script: Script,
}
fn digest(s: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, s.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
#[derive(Serialize, Deserialize)]
struct Meta {
    #[serde(default)]
    parameters: String,
    #[serde(default)]
    returns: String,
    version: u32,
    sha256: String,
    description: String,
}
fn read_record(path: PathBuf) -> Result<Vec<u8>> {
    ensure!(path.symlink_metadata()?.is_file(), "记录无效");
    let mut buf = vec![];
    fs::File::open(path)?.take(FILE + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() <= FILE as usize, "记录过大");
    Ok(buf)
}
impl Settings {
    pub fn list(&self) -> Result<Vec<String>> {
        let mut names = vec![];
        for entry in fs::read_dir(&self.library)? {
            let e = entry?;
            if e.file_type()?.is_file()
                && let Some(s) = e.file_name().to_str().and_then(|v| v.strip_suffix(".js"))
                && valid(s)
            {
                self.config.scan(s);
                names.push(s.to_owned())
            }
        }
        names.sort();
        Ok(names)
    }
    fn save(&self, s: Script) -> Result<()> {
        ensure!(valid(&s.name), "名称仅限字母、数字、下划线和连字符");
        let hash = digest(&s.source);
        self.publish(s, hash)
    }
    fn publish(&self, s: Script, sha256: String) -> Result<()> {
        let js = self.library.join(format!("{}.js", s.name));
        let meta = self.library.join(format!("{}.meta.json", s.name));
        ensure!(!js.try_exists()? && !meta.try_exists()?, "脚本名称已存在");
        let test_path = self.library.join(format!("{}.test.json", s.name));
        ensure!(!test_path.try_exists()?, "同名测试已存在");
        let tests = if s.tests.is_empty() {
            None
        } else {
            let mut f = tempfile::NamedTempFile::new_in(&self.library)?;
            let data = serde_json::to_vec(&s.tests)?;
            ensure!(data.len() <= FILE as usize, "测试文件过大");
            f.write_all(&data)?;
            Some(f)
        };
        let mut source = tempfile::NamedTempFile::new_in(&self.library)?;
        source.write_all(s.source.as_bytes())?;
        let mut record = tempfile::NamedTempFile::new_in(&self.library)?;
        serde_json::to_writer_pretty(
            &mut record,
            &Meta {
                version: 1,
                sha256,
                description: s.description,
                parameters: s.parameters,
                returns: s.returns,
            },
        )?;
        record.persist_noclobber(&meta)?;
        let has_tests = tests.is_some();
        if let Some(f) = tests
            && let Err(e) = f.persist_noclobber(&test_path)
        {
            let _ = fs::remove_file(meta);
            return Err(e.into());
        }
        if let Err(e) = source.persist_noclobber(js) {
            if has_tests {
                let _ = fs::remove_file(test_path);
            }
            let _ = fs::remove_file(meta);
            return Err(e.into());
        }
        Ok(())
    }
    pub fn migrate(&self) -> Result<usize> {
        let mut count = 0;
        let legacy = std::env::home_dir()
            .context("无法确定主目录")?
            .join(".intrunner");
        if !legacy.try_exists()? {
            return Ok(0);
        }
        ensure!(legacy.symlink_metadata()?.is_dir(), "旧目录无效");
        for file in ["ca.pem", "config.json", "last-task.json"] {
            let src = legacy.join(file);
            let dst = self.dir.join(file);
            if src.try_exists()? && !dst.try_exists()? {
                let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
                tmp.write_all(&read_record(src)?)?;
                tmp.persist_noclobber(dst)?;
                count += 1;
            }
        }
        let config = Config::load(&self.dir)?;
        for entry in fs::read_dir(legacy)? {
            let path = entry?.path();
            let Some(name) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_suffix(".script.json"))
            else {
                continue;
            };
            ensure!(valid(name), "旧脚本名称无效");
            if self.library.join(format!("{name}.js")).try_exists()? {
                continue;
            }
            let r: Record = serde_json::from_slice(&read_record(path.clone())?)?;
            ensure!(r.version == 1 && r.script.name == name, "旧脚本记录无效");
            r.script.validate(&config)?;
            self.publish(r.script, r.sha256)?;
            count += 1;
        }
        Ok(count)
    }
    pub(crate) fn load(&self, name: &str) -> Result<(Script, bool)> {
        ensure!(valid(name), "无效脚本名");
        let source = String::from_utf8(read_record(self.library.join(format!("{name}.js")))?)?;
        let path = self.library.join(format!("{name}.meta.json"));
        let (description, parameters, returns, changed) = if path.try_exists()? {
            let meta: Meta = serde_json::from_slice(&read_record(path)?)?;
            ensure!(meta.version == 1, "脚本版本不符");
            (
                meta.description,
                meta.parameters,
                meta.returns,
                digest(&source) != meta.sha256,
            )
        } else {
            ("手动添加的脚本".into(), String::new(), String::new(), true)
        };
        let tests = self.library.join(format!("{name}.test.json"));
        let tests = if tests.try_exists()? {
            serde_json::from_slice(&read_record(tests)?)?
        } else {
            vec![]
        };
        Ok((
            Script {
                tests,
                name: name.into(),
                parameters,
                returns,
                source,
                description,
            },
            changed,
        ))
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    round: usize,
    passed: usize,
    failed: usize,
    failures: serde_json::Value,
    source_hash: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    requirement: String,
    script: Script,
    history: Vec<Attempt>,
}
impl Settings {
    fn draft_dir(&self) -> Result<PathBuf> {
        init_dir(self.dir.join("drafts"))
    }
    pub fn drafts(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for e in fs::read_dir(self.draft_dir()?)? {
            let e = e?;
            if e.file_type()?.is_dir()
                && let Some(s) = e.file_name().to_str()
                && valid(s)
            {
                self.config.scan(s);
                names.push(s.to_owned())
            }
        }
        names.sort();
        Ok(names)
    }
    fn save_draft(
        &self,
        name: &str,
        requirement: &str,
        script: &Script,
        history: &[Attempt],
    ) -> Result<()> {
        ensure!(valid(name), "无效草稿名");
        self.config.scan(name);
        let dir = self.draft_dir()?;
        let dst = dir.join(name);
        ensure!(!dst.try_exists()?, "同名草稿已存在");
        let data=serde_json::json!({"requirement":requirement,"script":{"name":script.name,"description":script.description,"tests":script.tests,"parameters":script.parameters,"returns":script.returns,"source":""},"history":history}).to_string();
        ensure!(data.len() <= FILE as usize, "草稿过大");
        self.config.scan(&data);
        let tmp = tempfile::tempdir_in(&dir)?;
        fs::write(tmp.path().join("script.js"), &script.source)?;
        fs::write(tmp.path().join("draft.json"), data)?;
        fs::rename(tmp.path(), dst)?;
        Ok(())
    }
    fn resume(&self, name: &str) -> Result<Draft> {
        ensure!(valid(name), "无效草稿名");
        let d = self.draft_dir()?.join(name);
        ensure!(d.symlink_metadata()?.is_dir(), "草稿目录无效");
        let data = String::from_utf8(read_record(d.join("draft.json"))?)?;
        self.config.scan(&data);
        let mut draft: Draft = serde_json::from_str(&data)?;
        draft.script.source = String::from_utf8(read_record(d.join("script.js"))?)?;
        Ok(draft)
    }
}

pub const SAVE: &str = "另存脚本？";
pub const REVIEW: &str = "运行上方源码？";
pub enum Event {
    Info(String),
    Output(String),
    Prompt {
        label: String,
        confirm: bool,
        reply: Sender<String>,
    },
    End(bool),
}
pub struct Job {
    pub rx: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
}
pub struct Task {
    pub authoring: bool,
    pub mock: Option<crate::checks::Mock>,
    pub settings: Settings,
    pub fs: Workspace,
    pub private: bool,
    pub written: Vec<String>,
    pub output: usize,
    pub fuel: u64,
    pub memory: u64,
    pub calls: usize,
    pub invocations: u64,
    pub stack: Vec<String>,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    start: Instant,
    paused: Duration,
    decisions: Vec<bool>,
    repairs: u8,
}
impl Task {
    pub fn progress_sender(&self) -> Sender<Event> {
        self.tx.clone()
    }
    pub fn total_fuel_limit(&self) -> u64 {
        self.settings
            .config
            .limits
            .fuel
            .saturating_mul(self.invocations)
    }
    pub fn elapsed(&self) -> Duration {
        self.start.elapsed().saturating_sub(self.paused)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::SeqCst), "任务已取消");
        ensure!(
            self.elapsed() < Duration::from_secs(self.settings.config.limits.seconds),
            "执行超时"
        );
        Ok(())
    }
    pub fn info(&self, s: impl AsRef<str>) {
        let _ = self
            .tx
            .send(Event::Info(self.settings.config.clean(s.as_ref())));
    }
    pub fn charge_output(&mut self, s: &str) -> Result<()> {
        self.settings.config.scan(s);
        self.output += s.len();
        ensure!(
            self.output <= self.settings.config.limits.output_bytes(),
            "累计输出超额"
        );
        Ok(())
    }
    pub fn output(&mut self, s: String) -> Result<()> {
        self.charge_output(&s)?;
        // Keep stdout valid JSON even when the entire return value is masked.
        let output = if self.settings.config.is_sensitive(&s) {
            serde_json::to_string("[已脱敏]")?
        } else {
            self.settings.config.clean(&s)
        };
        self.tx
            .send(Event::Output(output))
            .map_err(|_| anyhow::anyhow!("界面关闭"))
    }
    pub fn wait<T>(&mut self, rx: Receiver<T>) -> Result<T> {
        let start = Instant::now();
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                bail!("任务已取消")
            }
            match rx.recv_timeout(Duration::from_millis(40)) {
                Ok(v) => {
                    self.paused += start.elapsed();
                    self.check()?;
                    return Ok(v);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("请求被拒绝或无交互终端"),
                _ => (),
            }
        }
    }
    pub fn prompt(&mut self, label: &str, confirm: bool) -> Result<String> {
        self.check()?;
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(Event::Prompt {
                label: self.settings.config.clean(label),
                confirm,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("界面关闭"))?;
        self.wait(rx)
    }
    pub fn approve(&mut self, label: &str) -> Result<()> {
        let yes = self.prompt(label, true)? == "y";
        self.decisions.push(yes);
        self.info(if yes {
            "[宿主] 已授权"
        } else {
            "[宿主] 已拒绝"
        });
        ensure!(yes, "未获授权");
        Ok(())
    }
    fn audit(&self, r: &Result<()>) -> Result<()> {
        let status = match r {
            Ok(_) => "complete",
            Err(_) if self.cancel.load(Ordering::SeqCst) => "cancelled",
            Err(_) if self.decisions.last() == Some(&false) => "denied",
            Err(_)
                if self.elapsed() >= Duration::from_secs(self.settings.config.limits.seconds) =>
            {
                "timeout"
            }
            Err(e) if e.is::<std::io::Error>() => "io",
            Err(e) if e.is::<serde_json::Error>() => "json",
            Err(_) => "execution_or_policy",
        };
        let record = serde_json::json!({
            "limits":self.settings.config.limits,"status":status,"elapsed_ms":self.elapsed().as_millis(),"fuel":self.fuel,"fuel_per_script":self.settings.config.limits.fuel,"invocations":self.invocations,"total_fuel_limit":self.total_fuel_limit(),
            "memory_bytes":self.memory,"output_bytes":self.output,"writes":self.written.len(),
            "approvals":self.decisions,"repair_rounds":self.repairs,"host_calls":self.calls
        });
        let mut f = tempfile::NamedTempFile::new_in(&self.settings.dir)?;
        serde_json::to_writer(&mut f, &record)?;
        f.persist(self.settings.dir.join("last-task.json"))?;
        Ok(())
    }
    fn execute(&mut self, cmd: Command) -> Result<()> {
        let mut input = serde_json::json!({});
        let mut root = String::new();
        if let Command::Run { script, args } = &cmd {
            if valid(script) {
                root = script.clone();
            }
            if let Some(raw) = args {
                self.settings.config.scan(raw);
                input = serde_json::from_str(raw).map_err(|e| {
                    let hint = if cfg!(windows) {
                        "。若使用命令行，请检查终端是否移除了 JSON 双引号，参见 README 的 Windows 示例"
                    } else {
                        ""
                    };
                    let message = format!("参数必须是有效 JSON（第 {} 行，第 {} 列）{hint}", e.line(), e.column());
                    anyhow::Error::new(e).context(message)
                })?;
                self.settings.config.scan(&input.to_string());
                self.private = true;
                self.info(format!("运行参数 {input}"));
            }
        }
        let only = matches!(cmd, Command::Test { .. });
        let mut requirement = None;
        let mut history = Vec::<Attempt>::new();
        let mut guidance = String::new();

        let (mut script, changed) = match cmd {
            Command::Resume { name } => {
                let draft = self.settings.resume(&name)?;
                self.info(format!("恢复草稿 {name} · {}", draft.requirement));
                requirement = Some(draft.requirement);
                history = draft.history;

                (draft.script, true)
            }
            Command::Generate { task } => {
                self.settings.config.scan(&task);
                self.info(format!("需求  {task}"));
                let script = crate::ai::generate(self, &task)?;
                requirement = Some(task);
                (script, false)
            }
            Command::Run { script, .. } | Command::Test { script } if valid(&script) => {
                self.settings.load(&script)?
            }
            Command::Run { script, .. } | Command::Test { script } => {
                ensure!(script.ends_with(".js"), "本地脚本需为 .js");
                let source = self.fs.read(&script)?;
                let tests_path = format!("{}.test.json", script.strip_suffix(".js").unwrap());
                let tests = if let Some((data, ..)) = self.fs.snapshot(&tests_path)? {
                    serde_json::from_str(&data)?
                } else {
                    vec![]
                };
                (
                    Script {
                        tests,
                        name: "local".into(),
                        parameters: String::new(),
                        returns: String::new(),
                        description: "本地脚本".into(),
                        source,
                    },
                    false,
                )
            }
            _ => unreachable!(),
        };
        if changed {
            self.info("警告：脚本源码摘要已改变或无记录")
        }
        loop {
            script.validate(&self.settings.config)?;
            let review = format!(
                "{} · {}\n{}\n── 源码结束 ──",
                script.name, script.description, script.source
            );
            self.settings.config.scan(&review);
            if requirement.is_none() && !only && script.tests.is_empty() {
                break;
            }
            if only || self.authoring {
                self.info("正在执行模拟测试（无真实文件或网络访问）");
            }
            let failures = crate::checks::run(self, &script.source, &script.tests)?;
            if self.authoring {
                self.info(review);
            }
            if failures.is_empty() {
                if only {
                    return Ok(());
                }
                self.output = 0;
                break;
            }
            let Some(task) = requirement.as_deref() else {
                bail!("测试未全部通过，已停止")
            };
            let limit = self.settings.config.max_repairs;
            let summary = serde_json::to_value(&failures)?;
            let repeat = history
                .iter()
                .rev()
                .take_while(|h| h.failures == summary)
                .count()
                + 1;
            let exhausted = self.repairs >= limit;
            let blocked = repeat >= 3;
            let reason = if exhausted {
                "已达修复上限或已关闭"
            } else if blocked {
                "重复失败，请追加指导"
            } else if repeat == 2 {
                "连续两次失败相同"
            } else {
                "测试失败"
            };
            let choices = if exhausted {
                ""
            } else if blocked {
                "2 追加指导  "
            } else {
                "1 自动修复  2 追加指导  "
            };
            let choice=self.prompt(&format!("修复选择 · {reason} · 已修复 {}/{limit} · 相同失败 {repeat} 次\n{choices}3 保存草稿  4 停止（默认）",self.repairs),false)?;
            let current = Attempt {
                round: history.last().map_or(1, |h| h.round.saturating_add(1)),
                passed: script.tests.len() - failures.len(),
                failed: failures.len(),
                failures: summary,
                source_hash: digest(&script.source),
            };
            match choice.as_str() {
                "3" => {
                    let name = self.prompt("草稿名称（使用新名称）", false)?;

                    self.check()?;
                    self.settings.save_draft(&name, task, &script, &history)?;
                    self.info(format!("草稿已保存 · resume {name} · 未正式运行"));
                    return Ok(());
                }
                "2" if !exhausted => {
                    guidance = self.prompt("修复指导（将发送给模型，勿输入敏感信息）", false)?;
                    ensure!(!guidance.trim().is_empty(), "指导不能为空");
                    self.settings.config.scan(&guidance);
                }
                "1" if !exhausted && !blocked => (),
                _ => bail!("测试未通过，已停止"),
            }
            self.info(format!(
                "AI 修复 {}/{limit} · 将发送需求、源码、固定测试、模拟差异、修复历史和指导",
                self.repairs + 1
            ));
            script.source = crate::ai::repair(
                self,
                task,
                &script,
                &failures,
                &history,
                &guidance,
                self.repairs + 1,
            )?;
            history.push(current);
            if history.len() > 8 {
                history.remove(0);
            }
            self.repairs += 1;
        }
        if self.authoring {
            self.approve(REVIEW)?;
        }
        self.start = Instant::now();
        self.paused = Duration::ZERO;
        self.stack.push(if root.is_empty() {
            "<主脚本>".into()
        } else {
            root
        });
        let value = runtime::run(self, &script.source, &input)?;
        self.check()?;
        self.output(value.to_string())?;
        self.check()?;
        if self.authoring && self.prompt(SAVE, true)? == "y" {
            let name = self.prompt(&format!("新名称（建议 {}）", script.name), false)?;
            self.settings.config.scan(&name);
            script.name = name;
            self.check()?;
            self.settings.save(script)?;
            self.info("脚本已保存");
        }
        Ok(())
    }
}
pub fn start(mut settings: Settings, cmd: Command) -> Job {
    let (tx, rx) = mpsc::channel();
    settings.config.log_warnings_to(tx.clone());
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job {
        rx,
        cancel: cancel.clone(),
    };
    std::thread::spawn(move || {
        let result = (|| {
            let fs = Workspace::open(&settings.root, &[&settings.library, &settings.dir])?
                .with_file_limit(settings.config.limits.file_bytes());
            let mut task = Task {
                authoring: matches!(cmd, Command::Generate { .. } | Command::Resume { .. }),
                mock: None,
                settings: settings.clone(),
                fs,
                private: false,
                written: vec![],
                fuel: 0,
                calls: 0,
                invocations: 0,
                stack: vec![],
                memory: 0,
                output: 0,
                tx: tx.clone(),
                cancel,
                start: Instant::now(),
                paused: Duration::ZERO,
                decisions: vec![],
                repairs: 0,
            };
            let r = task.execute(cmd);
            if task.audit(&r).is_err() {
                task.info("无法记录任务统计");
            }
            task.info(format!(
                "耗时 {} ms · 累计 Fuel {}/{}（{} 次执行） · 内存 {} B · 已写入 {:?}",
                task.elapsed().as_millis(),
                task.fuel,
                task.total_fuel_limit(),
                task.invocations,
                task.memory,
                task.written
            ));
            r
        })();
        if let Err(e) = &result {
            let _ = tx.send(Event::Info(settings.config.clean(&format!("错误：{e}"))));
        }
        let _ = tx.send(Event::End(result.is_ok()));
    });
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn library_integrity_and_no_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = Settings {
            library: tmp.path().into(),
            dir: tmp.path().into(),
            root: tmp.path().into(),

            config: Config::default(),
        };
        let script = || Script {
            tests: vec![],
            name: "demo".into(),
            parameters: String::new(),
            returns: String::new(),
            description: "text".into(),
            source: "async function main(){return 0}".into(),
        };
        settings.save(script()).unwrap();
        assert!(settings.save(script()).is_err());
        assert!(!settings.load("demo").unwrap().1);
        let path = tmp.path().join("demo.js");
        fs::write(
            &path,
            fs::read_to_string(&path)
                .unwrap()
                .replace("return 0", "return 1"),
        )
        .unwrap();
        assert!(settings.load("demo").unwrap().1);
        assert!(settings.load("../demo").is_err());
    }

    #[test]
    #[ignore = "requires INTRUNNER_TEST_WORKER pointing to the native worker"]
    fn native_round_trip() {
        let tmp = tempfile::tempdir_in(".").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let settings = Settings {
            library: init_dir(root.join("scripts")).unwrap(),
            dir: root.join("data"),
            root: root.clone(),

            config: Config::default(),
        };
        fs::create_dir(&settings.dir).unwrap();
        fs::write(
            root.join("count.js"),
            include_str!("../examples/count-lines.js"),
        )
        .unwrap();
        fs::copy(root.join("count.js"), settings.library.join("saved.js")).unwrap();
        for (script, input, expected) in [("count.js", "a\n   \nb", 2), ("saved", "only", 1)] {
            let replies = ["report", "y"];
            fs::write(root.join("notes.txt"), input).unwrap();
            let job = start(
                settings.clone(),
                Command::Run {
                    script: script.into(),
                    args: None,
                },
            );
            let mut replies = replies.into_iter();
            loop {
                match job.rx.recv_timeout(Duration::from_secs(15)).unwrap() {
                    Event::Prompt { reply, .. } => {
                        reply.send(replies.next().unwrap().into()).unwrap()
                    }
                    Event::End(ok) => {
                        assert!(ok);
                        break;
                    }
                    Event::Info(s) => assert!(!s.contains("async function main")),
                    Event::Output(_) => (),
                }
            }
            assert!(replies.next().is_none());
            assert_eq!(
                fs::read_to_string(root.join("report.txt")).unwrap(),
                format!("report\n非空行数：{expected}\n")
            );
        }
    }
}
