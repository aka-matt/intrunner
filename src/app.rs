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
    let path = std::env::home_dir()
        .context("无法确定主目录")?
        .join(".intrunner");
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
            "请检查 ~/.intrunner 属主与权限 (0700)"
        );
    }
    path.canonicalize().map_err(Into::into)
}
#[derive(Clone)]
pub struct Settings {
    pub dir: PathBuf,
    pub root: PathBuf,
    pub config: Config,
    pub seconds: u64,
    pub memory: u64,
    pub fuel: u64,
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
impl Settings {
    pub fn list(&self) -> Result<Vec<String>> {
        let mut names = vec![];
        for entry in fs::read_dir(&self.dir)? {
            let e = entry?;
            if e.file_type()?.is_file()
                && let Some(s) = e
                    .file_name()
                    .to_str()
                    .and_then(|v| v.strip_suffix(".script.json"))
                && valid(s)
                && self.config.scan(s).is_ok()
            {
                names.push(s.to_owned())
            }
        }
        names.sort();
        Ok(names)
    }
    fn save(&self, s: Script) -> Result<()> {
        ensure!(valid(&s.name), "名称仅限字母、数字、下划线和连字符");
        let path = self.dir.join(format!("{}.script.json", s.name));
        let mut f = tempfile::NamedTempFile::new_in(&self.dir)?;
        let data = serde_json::to_vec_pretty(&Record {
            version: 1,
            sha256: digest(&s.source),
            script: s,
        })?;
        ensure!(data.len() <= FILE as usize, "脚本记录过大");
        f.write_all(&data)?;
        f.as_file().sync_all()?;
        f.persist_noclobber(path)
            .map_err(|_| anyhow::anyhow!("保存失败，名称可能已存在"))?;
        Ok(())
    }
    fn load(&self, name: &str) -> Result<(Script, bool)> {
        ensure!(valid(name), "无效脚本名");
        let path = self.dir.join(format!("{name}.script.json"));
        ensure!(path.symlink_metadata()?.is_file(), "记录无效");
        let mut data = vec![];
        fs::File::open(path)?
            .take(FILE + 1)
            .read_to_end(&mut data)?;
        ensure!(data.len() <= FILE as usize, "记录过大");
        let r: Record = serde_json::from_slice(&data).context("记录格式无效")?;
        ensure!(
            r.version == 1 && r.script.name == name,
            "脚本版本或名称不符"
        );
        let changed = digest(&r.script.source) != r.sha256;
        Ok((r.script, changed))
    }
}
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
    pub settings: Settings,
    pub fs: Workspace,
    pub private: bool,
    pub written: Vec<String>,
    pub output: usize,
    pub fuel: u64,
    pub memory: u64,
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    start: Instant,
    paused: Duration,
    decisions: Vec<bool>,
}
impl Task {
    pub fn elapsed(&self) -> Duration {
        self.start.elapsed().saturating_sub(self.paused)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::SeqCst), "任务已取消");
        ensure!(
            self.elapsed() < Duration::from_secs(self.settings.seconds),
            "执行超时"
        );
        Ok(())
    }
    pub fn info(&self, s: impl AsRef<str>) {
        let _ = self
            .tx
            .send(Event::Info(self.settings.config.clean(s.as_ref())));
    }
    pub fn output(&mut self, s: String) -> Result<()> {
        self.output += s.len();
        ensure!(self.output <= 256 * 1024, "累计输出超额");
        self.tx
            .send(Event::Output(self.settings.config.clean(&s)))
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
            Err(_) if self.elapsed() >= Duration::from_secs(self.settings.seconds) => "timeout",
            Err(e) if e.is::<std::io::Error>() => "io",
            Err(e) if e.is::<serde_json::Error>() => "json",
            Err(_) => "execution_or_policy",
        };
        let record = serde_json::json!({
            "status":status,"elapsed_ms":self.elapsed().as_millis(),"fuel":self.fuel,
            "memory_bytes":self.memory,"output_bytes":self.output,"writes":self.written.len(),
            "approvals":self.decisions
        });
        let mut f = tempfile::NamedTempFile::new_in(&self.settings.dir)?;
        serde_json::to_writer(&mut f, &record)?;
        f.persist(self.settings.dir.join("last-task.json"))?;
        Ok(())
    }
    fn execute(&mut self, cmd: Command) -> Result<()> {
        let (mut script, changed) = match cmd {
            Command::Generate { task } => {
                self.settings.config.scan(&task)?;
                self.info(format!("需求  {task}"));
                (crate::ai::generate(self, &task)?, false)
            }
            Command::Run { script } if valid(&script) => self.settings.load(&script)?,
            Command::Run { script } => {
                ensure!(script.ends_with(".js"), "本地脚本需为 .js");
                let source = self.fs.read(&script)?;
                (
                    Script {
                        name: "local".into(),
                        description: "本地脚本".into(),
                        source,
                    },
                    false,
                )
            }
            _ => unreachable!(),
        };
        script.validate(&self.settings.config)?;
        if changed {
            self.info("警告：源码摘要已改变，请重新审阅")
        }
        let review = format!(
            "{} · {}\n{}\n── 源码结束 ──",
            script.name, script.description, script.source
        );
        self.settings.config.scan(&review)?;
        self.info(review);
        self.approve(REVIEW)?;
        self.start = Instant::now();
        self.paused = Duration::ZERO;
        runtime::run(self, &script.source)?;
        self.check()?;
        if self.prompt("另存脚本？", true)? == "y" {
            let name = self.prompt(&format!("新名称（建议 {}）", script.name), false)?;
            self.settings.config.scan(&name)?;
            script.name = name;
            self.check()?;
            self.settings.save(script)?;
            self.info("脚本已保存");
        }
        Ok(())
    }
}
pub fn start(settings: Settings, cmd: Command) -> Job {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job {
        rx,
        cancel: cancel.clone(),
    };
    std::thread::spawn(move || {
        let result = (|| {
            let fs = Workspace::open(&settings.root, &settings.dir)?;
            let mut task = Task {
                settings: settings.clone(),
                fs,
                private: false,
                written: vec![],
                fuel: 0,
                memory: 0,
                output: 0,
                tx: tx.clone(),
                cancel,
                start: Instant::now(),
                paused: Duration::ZERO,
                decisions: vec![],
            };
            let r = task.execute(cmd);
            if task.audit(&r).is_err() {
                task.info("无法记录任务统计");
            }
            task.info(format!(
                "耗时 {} ms · fuel {} · 内存 {} B · 已写入 {:?}",
                task.elapsed().as_millis(),
                task.fuel,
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
            dir: tmp.path().into(),
            root: tmp.path().into(),
            seconds: 10,
            memory: 64 << 20,
            fuel: 1_000_000,
            config: Config::default(),
        };
        let script = || Script {
            name: "demo".into(),
            description: "text".into(),
            source: "async function main(){return 0}".into(),
        };
        settings.save(script()).unwrap();
        assert!(settings.save(script()).is_err());
        assert!(!settings.load("demo").unwrap().1);
        let path = tmp.path().join("demo.script.json");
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
            dir: root.join(".intrunner"),
            root: root.clone(),
            seconds: 10,
            memory: 64 << 20,
            fuel: 1_000_000,
            config: Config::default(),
        };
        fs::create_dir(&settings.dir).unwrap();
        fs::write(
            root.join("count.js"),
            include_str!("../examples/count-lines.js"),
        )
        .unwrap();
        for (script, input, expected, replies) in [
            (
                "count.js",
                "a\n   \nb",
                2,
                vec!["y", "report", "y", "y", "saved"],
            ),
            ("saved", "only", 1, vec!["y", "report", "y", "n"]),
        ] {
            fs::write(root.join("notes.txt"), input).unwrap();
            let job = start(
                settings.clone(),
                Command::Run {
                    script: script.into(),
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
                    Event::Info(s) | Event::Output(s) => eprintln!("{s}"),
                }
            }
            assert_eq!(
                fs::read_to_string(root.join("report.txt")).unwrap(),
                format!("report\n非空行数：{expected}\n")
            );
        }
    }
}
