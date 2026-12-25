# intrunner

Rust 终端助手，使用原生 [jillclimb](https://github.com/openai/jillclimb/tree/e5474ac9121e949be6c1de8c71cf2e58aa5415dc) 执行 JavaScript。CLI 和 Ratatui 共用脚本库、任务控制器和权限检查。实验版仅用于受控测试目录。

## 工作目录与脚本库

`--workdir` 指定程序执行任务的工作目录，默认使用启动时的当前目录。相对路径、输入和报告均以它为基准。脚本库固定为可执行文件旁的 `scripts/`，切换工作目录不影响库。主程序所在目录需要可写。

- `run count-lines` 加载主程序旁的 `scripts/count-lines.js`。同名 `count-lines.meta.json` 存放说明、版本和摘要。可手动放入已有 JS，无元数据时需重新审阅。
- `run ./count-lines.js` 运行工作目录里的外部脚本。选择另存后复制到脚本库，原文件保留。脚本本身不能通过 fs 访问脚本库。
- 升级时执行 `./intrunner migrate` 从 `~/.intrunner/` 导入旧脚本、配置、CA 证书和任务统计，跳过已有文件并保留旧文件。正常运行只使用主程序旁的 `data/` 和 `scripts/`，脚本无法访问这两个目录。
- Debug 和 Release 各有独立脚本库与 data 目录。开发时 `cargo clean` 会删除 target 里的脚本库。长期使用请将两个可执行文件及 scripts、data 一起放到固定的用户可写目录。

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

## 自动测试和回归

生成时会在自定义系统提示词后追加 [测试格式要求](test_contract.md)。模型必须同时返回 JS 和 1–12 个测试用例。每例由独立的 jillclimb 执行器编译并运行，文件和用户输入由内存模拟，禁止真实网络和 AI 调用。用例共享测试阶段的执行时限和输出额度。测试结束后显示报告和源码，全部通过才能确认正式执行。正式执行仍会逐次申请权限。

选择保存后，脚本库会同时写入 `名称.js`、`名称.meta.json` 和 `名称.test.json`。运行有配套测试的脚本会自动回归；旧脚本没有测试文件时仍可直接审阅运行。仅测试时在 TUI 选中脚本按 t，或执行以下命令。

```sh
./intrunner --workdir ./examples test ./count-lines.js
./intrunner test count-lines
```

[示例用例](examples/count-lines.test.json) 是一个 JSON 数组。每例通过 files 提供模拟文件、inputs 顺序回答 io.ask，expected 必须与返回值一致，writes 匹配所有写过的文件及最终内容，output 匹配 io.print 字符串序列。测试仅覆盖这些模拟场景，无法证明模型理解了需求。请审阅用例和源码。需要真实外部服务的路径会测试失败。

## 修改生成提示词

启动时若主程序旁的 `data/system_prompt.md` 不存在，程序会从构建时的默认模板 [system_prompt.md](system_prompt.md) 创建它。直接编辑 `data/system_prompt.md` 并保存为 UTF-8，CLI 和已打开的 TUI 在下次生成时都会重新读取。已有文件不会被覆盖。请保留脚本 JSON 返回格式要求，勿写入凭据。该提示词只用于生成脚本，不影响脚本内的 `ai.ask()`。

## 接入模型

运行一次 `intrunner list` 初始化主程序旁的 `data` 和 `scripts` 目录。将 `config.example.json` 复制到该程序的 `data/config.json`，填写实际密钥和可用的模型 ID，重启程序读取配置。Unix 下建议配置文件权限为 0600，目录须为 0700。明文密钥仅供本地测试，不要提交或分享实际配置。

```json
{
  "provider": "openai",
  "api_key": "",
  "model": "gpt-4.1-mini",
  "stream": true,
  "max_tokens": 4096,
  "timeout": 60,
  "endpoint": "",
  "key_env": "",
  "targets": [],
  "sensitive": [],
  "trust_private_ca": false
}
```

- `provider` 选择 `openai`（[Chat Completions](https://platform.openai.com/docs/api-reference/chat/create)）、`responses`（OpenAI Responses）或 `anthropic`（[Messages](https://platform.claude.com/docs/en/api/messages/create)）。当 provider 为 openai 且地址路径以 /responses 结尾时，自动按 Responses 协议发送 input 和 instructions，并设置 store=false。切换时同时修改模型和密钥。留空的 endpoint 自动选择官方完整地址。第三方兼容服务需填完整 HTTPS 接口地址，密钥将发往此地址。
- `stream` 为 true 时逐事件读取 SSE，显示接收进度，收到结束标记并通过校验后展示完整内容。false 使用普通 JSON。两种模式均用于生成脚本和 ai.ask。只处理文本，不支持工具调用和思维块。
- `max_tokens` 对应 Chat Completions 的 max_completion_tokens、Responses 的 max_output_tokens 或 Anthropic 的 max_tokens。timeout 是整个请求的秒数，含流式读取，允许 1–120 秒。
- `api_key` 优先，留空时读取 key_env 指定的环境变量，默认分别为 OPENAI_API_KEY 或 ANTHROPIC_API_KEY。授权预览隐藏密钥。trust_private_ca 仅在需要额外信任 `data/ca.pem` 时启用。

```sh
./intrunner --workdir ./examples generate "统计 notes.txt 非空行数，询问标题，写入 report.txt"
```

初次生成会展示目标和请求正文，发送需求及 API 说明。要求模型正文包含 `name`、`description`、`source` 三个字符串和 `tests` 数组的 JSON 对象，源码定义 `async function main()`，返回 JSON 值。脚本名称接受 1–64 个 ASCII 字母、数字、下划线或连字符。每次运行均需重新审阅并授权。库中保存版本、说明、明文源码和 SHA-256 摘要。摘要只能检测变化，不能证明来源。最近一次任务的资源统计和授权布尔值保存在 `data/last-task.json`。

## MuleSoft 配置对比

[脚本](examples/mule-yaml-audit.js)和[模拟测试](examples/mule-yaml-audit.test.json)可一起复制到可执行文件旁的 scripts 目录。更新程序时请一并更新 intrunner_worker。

```sh
./intrunner --workdir ./temp_workdir test mule-yaml-audit
./intrunner --workdir ./temp_workdir run mule-yaml-audit
```

从工作区根目录递归查找允许访问的 .yaml 和 .yml 文件，包含 common.yaml。批准后在工作区写入 mule-yaml-report.md。每行是一个配置键，每列是一个文件，Y 表示存在，短横线表示缺失。All 列只在全部文件都包含该键时为 Y。只比较键是否存在，配置值不会写入报告。点号分隔嵌套层级，键名本身的点号和反斜线会转义。数组、空映射和 null 作为叶子，空文件也参与比较。遇到无法解析或被阻断的文件会终止任务。

## JS API 和边界

所有调用均使用 `await`，见 [示例脚本](examples/count-lines.js)。拒绝请求会终止任务。

| 调用 | 行为 |
| --- | --- |
| `fs.list(".")`、`fs.readText(path)` | 返回名称数组、UTF-8 文本。拒绝隐藏路径、链接、设备、受保护文件和越界路径 |
| `fs.entries(".")` | 按名称排序的直接子项数组，每项为 `{name,dir}`，dir 为布尔值 |
| `fs.yamlKeys(path)` | 宿主读取、扫描并解析单个 YAML 文档，返回排序后的叶子键路径数组。拒绝重复键和合并键，敏感内容检查与 readText 相同 |
| `fs.writeText(path,text)` | 展示目标和完整前后内容，批准后复核再原子发布。禁止删除 |
| `io.print(text)`、`io.ask(prompt)` | 标记脚本输出，提问返回字符串 |
| `system.usage()` | 返回执行时间、燃料、内存、输出和限额 |
| `net.request({url,method,headers,body})` | 仅限 targets 完整 HTTPS URL，允许 GET 或 POST，可选字符串正文及小写 accept、content-type 头，返回文本 |
| `ai.ask(text)` | 仅发往配置的模型，返回文本 |

每次外发独立授权，禁用代理、重定向与自动重试。脚本列目录、读文件、申请写入或接收输入后，本任务后续外发全部阻断，包括排队调用。敏感字符串及常见凭据模式会阻断请求，无法识别所有编码变形。

全局参数须置于子命令前。默认 `--seconds 10 --memory-mib 64 --fuel 1000000`。两行样本在 Linux 上的 Realm 约用 2.3 万 Fuel。编译和 Realm 分别使用 jillclimb 预算，内存限额不等于进程 RSS。用户等待及独立超时的网络等待不计入执行时限。单文件与网络响应正文各限 1 MiB，SSE 含事件开销上限 8 MiB，累计输出 256 KiB，单条管道消息 8 MiB，最多 256 次宿主请求。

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
