# intrunner

Rust 终端助手，使用原生 [jillclimb](https://github.com/openai/jillclimb/tree/e5474ac9121e949be6c1de8c71cf2e58aa5415dc) 执行 JavaScript。CLI 和 Ratatui 共用脚本库、任务控制器和权限检查。实验版仅用于受控测试目录。

## 离线试用

解压对应平台的 ZIP，保持 `intrunner` 和 `intrunner_worker` 同目录。Windows 使用对应的 `.exe`。Linux 需要兼容的 glibc。在交互终端中执行以下命令。

```sh
./intrunner --workdir ./examples run ./count-lines.js
./intrunner list
./intrunner --workdir ./examples tui
```

1. 审阅脚本，输入 `y` 再按 Enter。输入标题，核对写入预览后同意。示例初次统计是 2 行。
2. 在另存提示输入 `y`，再输入 `count-lines`。已有名称不会被覆盖。
3. 修改 `examples/notes.txt`，用 TUI 选中已保存脚本，按 Enter。检查新计数和覆盖预览，留空按 Enter 会拒绝写入。也可以执行 `./intrunner --workdir ./examples run count-lines`。
4. TUI 中用 ↑↓ 选择、g 生成、r 打开本地脚本、PgUp/PgDn 翻页。Ctrl+C 或 Esc 取消，空闲时 q 退出。空闲时用 +/- 调整时限，f/F 减半或加倍 Fuel，m/M 调整内存。

CLI 把脚本输出和结果写入 stdout，提示和错误写入 stderr。stdin 或 stderr 非交互时拒绝输入与授权，失败返回非零。脚本路径以工作区为基准，使用正斜杠。请勿在脚本提问时输入密钥。

## 接入模型

运行一次 `intrunner list` 初始化当前用户主目录中的 `.intrunner`，Unix 权限须为 0700。在该目录创建 `config.json`，按实际服务替换地址和模型。

```json
{
  "endpoint": "https://model.example.org/v1/chat/completions",
  "model": "your-model",
  "key_env": "OPENAI_API_KEY",
  "timeout": 20,
  "targets": ["https://api.example.org/status"],
  "sensitive": ["internal-project-code"]
}
```

在主进程环境中设置 `key_env` 指定的凭据。默认不联网。可选的 `trust_private_ca` 默认为 false，启用时额外信任私有目录里的 `ca.pem`，仅应使用自己信任的证书。

```sh
./intrunner --workdir ./examples generate "统计 notes.txt 非空行数，询问标题，写入 report.txt"
```

初次生成会展示目标和请求正文，发送需求及 API 说明。要求模型正文仅包含 `name`、`description`、`source` 三个字符串字段组成的 JSON 对象，源码定义 `async function main()`，返回 JSON 值。脚本名称接受 1–64 个 ASCII 字母、数字、下划线或连字符。每次运行均需重新审阅并授权。库中保存版本、说明、明文源码和 SHA-256 摘要。摘要只能检测变化，不能证明来源。最近一次任务的资源统计和授权布尔值保存在 `last-task.json`。

## JS API 和边界

所有调用均使用 `await`，见 [示例脚本](examples/count-lines.js)。拒绝请求会终止任务。

| 调用 | 行为 |
| --- | --- |
| `fs.list(".")`、`fs.readText(path)` | 返回名称数组、UTF-8 文本。拒绝隐藏路径、链接、设备、受保护文件和越界路径 |
| `fs.writeText(path,text)` | 展示目标和完整前后内容，批准后复核再原子发布。禁止删除 |
| `io.print(text)`、`io.ask(prompt)` | 标记脚本输出，提问返回字符串 |
| `system.usage()` | 返回执行时间、燃料、内存、输出和限额 |
| `net.request({url,method,headers,body})` | 仅限 targets 完整 HTTPS URL，允许 GET 或 POST，可选字符串正文及小写 accept、content-type 头，返回文本 |
| `ai.ask(text)` | 仅发往配置的模型，返回文本 |

每次外发独立授权，禁用代理、重定向与自动重试。脚本列目录、读文件、申请写入或接收输入后，本任务后续外发全部阻断，包括排队调用。敏感字符串及常见凭据模式会阻断请求，无法识别所有编码变形。

全局参数须置于子命令前。默认 `--seconds 10 --memory-mib 64 --fuel 1000000`。两行样本在 Linux 上的 Realm 约用 2.3 万 Fuel。编译和 Realm 分别使用 jillclimb 预算，内存限额不等于进程 RSS。用户等待及独立超时的网络等待不计入执行时限。单文件与网络响应各限 1 MiB，累计输出 256 KiB，单条管道消息 8 MiB，最多 256 次宿主请求。

执行器清空环境，每次任务创建新 Realm，通过专用标准流传输限长 JSON。解释器等待补额时结束任务。取消不会回滚已完成的写入，也无法撤回已发出的网络请求。进程分离仅用于故障恢复，尚无系统级隔离或完整安全审计。请使用无敏感数据、无其他进程并发修改的测试目录。文件保护依赖本地文件系统的目录句柄和重命名语义，不保证抵抗恶意并发换名、特殊挂载或所有平台别名。

## 源码构建与测试

Linux 和 macOS 使用 Git、Rust 1.101.0、Bazel 9.3.3（可用 Bazelisk）、Python 3。首次构建需下载上游和工具链。Linux 要求支持 close_range CLOEXEC。默认将上游独立检出至 target/jillclimb，构建脚本会在该临时检出中安装 bin 目标。不要把 JILL_DIR 指向个人开发检出。

```sh
runtime/build.sh release
cargo build --release --locked
INTRUNNER_TEST_WORKER=target/release/intrunner_worker cargo test --locked -- --include-ignored
python3 tests/worker.py target/release/intrunner_worker
python3 tests/terminal.py target/release/intrunner
python3 runtime/package.py
```

终端集成测试需要 OpenSSL、Unix PTY 和回环套接字，使用临时主目录和本地 HTTPS 模拟服务。开发模式运行 `runtime/build.sh` 和 `cargo build --locked`，产物位于 target/debug。

该上游提交的 Bazel 宿主工具链只列出 Linux 和 macOS。Windows 流程先在 Linux 运行 `python3 runtime/export.py target/jillclimb`，把 Bazel 导出的 target/native 源码工作区传到 Windows，再用原生 Cargo 编译同一解释器及测试。具体步骤见 [.github/workflows/native.yml](.github/workflows/native.yml)。Windows 作业覆盖原生宿主、执行器和共享控制器，交互终端仍须原机验收。
