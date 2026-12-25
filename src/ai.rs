use crate::{
    app::{Task, valid},
    files::FILE,
};
use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::Path,
    sync::{LazyLock, mpsc},
    time::Duration,
};

static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)(sk-[a-z0-9_-]{12,}|AKIA[A-Z0-9]{16}|gh[pousr]_[a-z0-9_]{12,}|-----BEGIN [^-]*PRIVATE KEY|bearer\s+\S+|(?:api[_-]?key|password|secret|token)\s*[:=]\s*\S+)").unwrap()
});
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    endpoint: String,
    model: String,
    key_env: String,
    timeout: u64,
    targets: Vec<String>,
    trust_private_ca: bool,
    #[serde(skip)]
    ca: Option<reqwest::Certificate>,
    sensitive: Vec<String>,
    #[serde(skip)]
    key: Option<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            model: String::new(),
            key_env: "OPENAI_API_KEY".into(),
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
        ensure!(
            (1..=120).contains(&c.timeout)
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
        c.key = std::env::var(&c.key_env).ok().filter(|v| !v.is_empty());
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
        Some(c.key.context("缺少模型环境凭据")?)
    } else {
        None
    };
    let preview = format!(
        "{} {}\n请求头 {:?}{}\n正文 {:?}\n允许单次发送？",
        r.method,
        url,
        r.headers,
        if ai { " + 宿主认证" } else { "" },
        r.body
    );
    task.settings.config.scan(&preview)?;
    task.approve(&preview)?;
    task.check()?;
    let (tx, rx) = mpsc::channel();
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
                req = req.bearer_auth(k)
            }
            let response = req.body(r.body).send()?;
            ensure!(response.status().is_success(), "HTTP 请求失败");
            let mut text = String::new();
            response.take(FILE + 1).read_to_string(&mut text)?;
            ensure!(text.len() <= FILE as usize, "响应超额");
            Ok(text)
        })();
        let _ = tx.send(response.map_err(|_| anyhow::anyhow!("网络失败、超时或响应过大")));
    });
    let text = task.wait(rx)??;
    task.settings.config.scan(&text)?;
    Ok(text)
}
const API: &str = "Return only a JSON object with name (ASCII slug), description and source (JavaScript string). Define async function main() returning a JSON value. Await each API: fs.list(relativePath), fs.readText(relativePath), fs.writeText(relativePath,text), io.print(text), io.ask(prompt), system.usage(), net.request({url,method,body,headers}), ai.ask(text). No network after local reads or input. No imports or shell. Host previews writes.";
pub fn chat(task: &mut Task, text: &str, generate: bool) -> Result<String> {
    let c = &task.settings.config;
    c.scan(text)?;
    ensure!(
        !c.model.is_empty(),
        "请配置 ~/.intrunner/config.json 的 endpoint 和 model"
    );
    let mut messages = vec![];
    if generate {
        messages.push(json!({"role":"system","content":API}));
    }
    messages.push(json!({"role":"user","content":text}));
    let r = Request {
        url: c.endpoint.clone(),
        method: "POST".into(),
        headers: [("content-type".into(), "application/json".into())].into(),
        body: json!({"model":c.model,"messages":messages}).to_string(),
    };
    let response: Value = serde_json::from_str(&send(task, r, true)?).context("模型响应无效")?;
    let msg = &response["choices"][0]["message"];
    ensure!(
        msg["tool_calls"].is_null() && msg["refusal"].is_null(),
        "不支持的模型响应"
    );
    let s = msg["content"].as_str().context("模型响应无正文")?;
    task.settings.config.scan(s)?;
    Ok(s.into())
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
