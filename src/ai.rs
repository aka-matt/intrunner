use crate::{
    app::{Task, valid},
    files::FILE,
};
use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
    sync::{LazyLock, mpsc},
    time::Duration,
};

static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)(sk-[a-z0-9_-]{12,}|AKIA[A-Z0-9]{16}|gh[pousr]_[a-z0-9_]{12,}|-----BEGIN [^-]*PRIVATE KEY|bearer\s+\S+|(?:api[_-]?key|password|secret|token)\s*[:=]\s*\S+)").unwrap()
});
#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Openai,
    Anthropic,
}
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    provider: Provider,
    stream: bool,
    max_tokens: u32,
    endpoint: String,
    model: String,
    key_env: String,
    timeout: u64,
    targets: Vec<String>,
    trust_private_ca: bool,
    #[serde(skip)]
    ca: Option<reqwest::Certificate>,
    sensitive: Vec<String>,
    #[serde(rename = "api_key", alias = "apikey")]
    key: Option<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            provider: Provider::Openai,
            stream: false,
            max_tokens: 4096,
            endpoint: String::new(),
            model: String::new(),
            key_env: String::new(),
            timeout: 20,
            targets: vec![],
            trust_private_ca: false,
            ca: None,
            sensitive: vec![],
            key: None,
        }
    }
}
impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join("config.json");
        let mut c: Self = if path.try_exists()? {
            ensure!(path.symlink_metadata()?.is_file(), "配置文件无效");
            serde_json::from_reader(std::fs::File::open(path)?.take(FILE))
                .context("配置文件格式无效")?
        } else {
            Self::default()
        };
        let (url, env) = match c.provider {
            Provider::Openai => (
                "https://api.openai.com/v1/chat/completions",
                "OPENAI_API_KEY",
            ),
            Provider::Anthropic => ("https://api.anthropic.com/v1/messages", "ANTHROPIC_API_KEY"),
        };
        if c.endpoint.is_empty() {
            c.endpoint = url.into();
        }
        if c.key_env.is_empty() {
            c.key_env = env.into();
        }
        ensure!(
            c.max_tokens > 0
                && (1..=120).contains(&c.timeout)
                && valid(&c.key_env)
                && !c.sensitive.iter().any(String::is_empty),
            "配置参数无效"
        );
        if c.trust_private_ca {
            let ca = dir.join("ca.pem");
            ensure!(
                ca.symlink_metadata()?.is_file() && ca.metadata()?.len() <= FILE,
                "CA 无效"
            );
            c.ca = Some(reqwest::Certificate::from_pem(&std::fs::read(ca)?)?);
        }
        c.key = c
            .key
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var(&c.key_env).ok().filter(|v| !v.is_empty()));
        Ok(c)
    }
    pub fn scan(&self, s: &str) -> Result<()> {
        ensure!(
            !SECRET.is_match(s)
                && !self
                    .sensitive
                    .iter()
                    .chain(self.key.iter())
                    .any(|v| s.contains(v)),
            "敏感内容已阻断"
        );
        Ok(())
    }
    pub fn clean(&self, s: &str) -> String {
        if self.scan(s).is_err() {
            return "[已脱敏]".into();
        }
        s.chars().map(|c| {
            let invisible=matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{feff}');
            if (c.is_control() && c!='\n') || invisible {'�'} else {c}
        }).collect()
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    #[serde(default)]
    pub tests: Vec<crate::checks::Case>,
    pub name: String,
    pub description: String,
    pub source: String,
}
impl Script {
    pub fn validate(&self, c: &Config) -> Result<()> {
        ensure!(
            valid(&self.name)
                && !self.description.trim().is_empty()
                && self.description.len() <= 2048
                && self.source.len() <= FILE as usize
                && self.source.contains("async function main("),
            "脚本格式无效"
        );
        for s in [&self.name, &self.description, &self.source] {
            c.scan(s)?;
        }
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    url: String,
    method: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    headers: std::collections::BTreeMap<String, String>,
}
impl Request {
    fn validate(&self, c: &Config, ai: bool) -> Result<Url> {
        ensure!(
            if ai {
                self.url == c.endpoint && !c.endpoint.is_empty()
            } else {
                c.targets.contains(&self.url)
            },
            "未配置该目标"
        );
        let url = Url::parse(&self.url).context("URL 无效")?;
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url.as_str() == self.url,
            "仅支持规范 HTTPS 地址"
        );
        ensure!(
            self.method == "POST" || (self.method == "GET" && self.body.is_empty()),
            "方法无效"
        );
        ensure!(
            self.body.len() <= FILE as usize && self.url.len() <= 4096,
            "外发超额"
        );
        c.scan(&self.url)?;
        c.scan(&self.body)?;
        for (k, v) in &self.headers {
            ensure!(
                matches!(k.as_str(), "accept" | "content-type")
                    && v.len() <= 256
                    && v.bytes().all(|b| b.is_ascii_graphic() || b == b' '),
                "请求头受限"
            );
            c.scan(k)?;
            c.scan(v)?;
        }
        Ok(url)
    }
}
pub fn send(task: &mut Task, r: Request, ai: bool) -> Result<String> {
    ensure!(!task.private, "读取本地数据或接收输入后禁止外发");
    let c = task.settings.config.clone();
    let url = r.validate(&c, ai)?;
    let key = if ai {
        Some(
            c.key
                .clone()
                .context("请在 data/config.json 填写 api_key 或设置环境凭据")?,
        )
    } else {
        None
    };
    let preview = format!(
        "{} {}\n请求头 {:?}{}\n正文 {:?}\n允许单次发送？",
        r.method,
        url,
        r.headers,
        if ai && c.provider == Provider::Anthropic {
            " + x-api-key [隐藏] + anthropic-version 2023-06-01"
        } else if ai {
            " + Authorization [隐藏]"
        } else {
            ""
        },
        r.body
    );
    task.settings.config.scan(&preview)?;
    task.approve(&preview)?;
    task.check()?;
    let (tx, rx) = mpsc::channel();
    let progress = task.progress_sender();
    std::thread::spawn(move || {
        let response = (|| -> Result<String> {
            let mut builder = Client::builder();
            if let Some(cert) = c.ca {
                builder = builder.add_root_certificate(cert);
            }
            let client = builder
                .no_proxy()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(c.timeout))
                .build()?;
            let mut req = client.request(r.method.parse()?, url);
            for (k, v) in r.headers {
                req = req.header(k, v)
            }
            if let Some(k) = key {
                req = match c.provider {
                    Provider::Openai => req.bearer_auth(k),
                    Provider::Anthropic => req
                        .header("x-api-key", k)
                        .header("anthropic-version", "2023-06-01"),
                }
            }
            let response = req.body(r.body).send()?;
            ensure!(response.status().is_success(), "HTTP 请求失败");
            if ai && c.stream {
                return stream_text(response, c.provider, |n| {
                    progress
                        .send(crate::app::Event::Info(format!("[AI] 已接收 {n} 字节")))
                        .map_err(|_| anyhow::anyhow!("取消"))
                });
            }
            let mut text = String::new();
            response.take(FILE + 1).read_to_string(&mut text)?;
            ensure!(text.len() <= FILE as usize, "响应超额");
            if ai {
                return response_text(&serde_json::from_str(&text)?, c.provider);
            }
            Ok(text)
        })();
        let _ = tx
            .send(response.map_err(|_| anyhow::anyhow!("网络或 HTTP 失败、超时、响应无效或超额")));
    });
    let text = task.wait(rx)??;
    task.settings.config.scan(&text)?;
    Ok(text)
}
pub fn init_prompt(dir: &Path) -> Result<()> {
    let path = dir.join("system_prompt.md");
    match path.symlink_metadata() {
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    use std::io::Write;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(include_bytes!("../system_prompt.md"))?;
    match f.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn read_prompt(dir: &Path, c: &Config) -> Result<String> {
    let path = dir.join("system_prompt.md");
    ensure!(path.symlink_metadata()?.is_file(), "提示词必须是普通文件");
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(FILE + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() <= FILE as usize && !text.trim().is_empty(),
        "提示词为空或超额"
    );
    c.scan(&text)?;
    Ok(text)
}

pub fn chat(task: &mut Task, text: &str, generate: bool) -> Result<String> {
    let c = &task.settings.config;
    c.scan(text)?;
    ensure!(
        !c.model.is_empty(),
        "请配置 主程序旁 data/config.json 的 endpoint 和 model"
    );
    let prompt = generate
        .then(|| {
            read_prompt(&task.settings.dir, c)
                .map(|p| format!("{p}\n{}", include_str!("../test_contract.md")))
                .context("请检查 data/system_prompt.md 的内容、编码与权限")
        })
        .transpose()?;
    let mut body =
        json!({"model":c.model,"messages":[{"role":"user","content":text}],"stream":c.stream});
    match c.provider {
        Provider::Openai => {
            body["max_completion_tokens"] = json!(c.max_tokens);
            if let Some(prompt) = prompt {
                body["messages"] =
                    json!([{"role":"system","content":prompt},{"role":"user","content":text}]);
            }
        }
        Provider::Anthropic => {
            body["max_tokens"] = json!(c.max_tokens);
            if let Some(prompt) = prompt {
                body["system"] = json!(prompt);
            }
        }
    }
    send(
        task,
        Request {
            url: c.endpoint.clone(),
            method: "POST".into(),
            headers: [("content-type".into(), "application/json".into())].into(),
            body: body.to_string(),
        },
        true,
    )
}
fn text_block(block: &Value) -> Result<&str> {
    ensure!(block["type"] == "text", "非文本块");
    block["text"].as_str().context("缺少文本")
}
fn check_stop(reason: &Value) -> Result<()> {
    ensure!(
        reason.is_null() || matches!(reason.as_str(), Some("stop" | "end_turn" | "stop_sequence")),
        "模型未正常完成"
    );
    Ok(())
}
fn response_text(v: &Value, provider: Provider) -> Result<String> {
    ensure!(v["error"].is_null(), "模型错误");
    match provider {
        Provider::Openai => {
            let choice = &v["choices"][0];
            check_stop(&choice["finish_reason"])?;
            let msg = &choice["message"];
            ensure!(
                msg["tool_calls"].is_null() && msg["refusal"].is_null(),
                "拒绝或工具调用"
            );
            Ok(msg["content"].as_str().context("缺少正文")?.into())
        }
        Provider::Anthropic => {
            check_stop(&v["stop_reason"])?;
            let mut s = String::new();
            for block in v["content"].as_array().context("缺少正文")? {
                s.push_str(text_block(block)?)
            }
            ensure!(!s.is_empty(), "空响应");
            Ok(s)
        }
    }
}
fn stream_text(
    input: impl Read,
    provider: Provider,
    mut progress: impl FnMut(usize) -> Result<()>,
) -> Result<String> {
    let mut reader = BufReader::new(input.take(FILE + 1));
    let mut text = String::new();
    let mut data = String::new();
    let mut bytes = 0;
    let mut next = 1;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        bytes += n;
        ensure!(n > 0 && bytes <= FILE as usize, "流中断或超额");
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(part) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(part.trim_start());
        }
        if !line.is_empty() || data.is_empty() {
            continue;
        }
        if provider == Provider::Openai && data == "[DONE]" {
            break;
        }
        let v: Value = serde_json::from_str(&data)?;
        data.clear();
        ensure!(v["error"].is_null(), "服务错误");
        match provider {
            Provider::Openai => {
                let choices = v["choices"].as_array().context("无 choices")?;
                if choices.is_empty() {
                    continue;
                }
                let ch = &choices[0];
                check_stop(&ch["finish_reason"])?;
                let d = &ch["delta"];
                ensure!(
                    d["tool_calls"].is_null() && d["refusal"].is_null(),
                    "不支持工具或拒绝"
                );
                if let Some(chunk) = d["content"].as_str() {
                    text.push_str(chunk)
                }
            }
            Provider::Anthropic => match v["type"].as_str() {
                Some("message_stop") => break,
                Some("message_start" | "ping" | "content_block_stop") => (),
                Some("content_block_start") => text.push_str(text_block(&v["content_block"])?),
                Some("content_block_delta") => {
                    ensure!(v["delta"]["type"] == "text_delta", "非文本增量");
                    text.push_str(v["delta"]["text"].as_str().context("缺少增量")?);
                }
                Some("message_delta") => check_stop(&v["delta"]["stop_reason"])?,
                _ => anyhow::bail!("未知事件"),
            },
        }
        if text.len() >= next {
            progress(text.len())?;
            next = text.len() + 4096;
        }
    }
    ensure!(!text.is_empty(), "空响应");
    Ok(text)
}
pub fn generate(task: &mut Task, text: &str) -> Result<Script> {
    serde_json::from_str(&chat(task, text, true)?).context("模型必须仅返回脚本 JSON")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn screen_private_data_and_control_sequences() {
        let c = Config {
            sensitive: vec!["private!".into()],
            ..Config::default()
        };
        for v in [
            "sk-1234567890abcdef",
            "private!",
            "-----BEGIN PRIVATE KEY-----",
            "password=abc",
        ] {
            assert!(c.scan(v).is_err());
            assert_eq!(c.clean(v), "[已脱敏]");
        }
        assert!(!c.clean("\x1b[31m\u{202e}").contains(['\x1b', '\u{202e}']));
    }
    #[test]
    fn restrict_outbound_request() {
        let c = Config {
            targets: vec!["https://example.org/".into(), "http://example.org/".into()],
            ..Config::default()
        };
        let mut r: Request =
            serde_json::from_value(json!({"url":"https://example.org/","method":"GET"})).unwrap();
        assert!(r.validate(&c, false).is_ok());
        r.headers.insert("authorization".into(), "x".into());
        assert!(r.validate(&c, false).is_err());
        r.headers.clear();
        for url in [
            "http://example.org/",
            "https://example.org/other",
            "https://example.org.evil/",
        ] {
            r.url = url.into();
            assert!(r.validate(&c, false).is_err());
        }
    }
}

#[test]
fn reload_prompt_without_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = Config::default();
    init_prompt(root).unwrap();
    assert_eq!(
        read_prompt(root, &config).unwrap(),
        include_str!("../system_prompt.md")
    );
    for value in ["修改提示词", "第二版"] {
        std::fs::write(root.join("system_prompt.md"), value).unwrap();
        init_prompt(root).unwrap();
        assert_eq!(read_prompt(root, &config).unwrap(), value);
    }
    std::fs::write(root.join("system_prompt.md"), " ").unwrap();
    assert!(read_prompt(root, &config).is_err());
}
