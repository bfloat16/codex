# 用 Fake Server 测试 Codex

在仓库根目录执行以下命令，使用 Python 3.10 或更高版本。首次测试或修改 Rust 代码后，先编译本地 CLI。

```bash
cargo build -p codex-cli --bin codex
```

## 一键测试

测试会自动启动服务并创建临时 `CODEX_HOME`，无需手动配置。使用 `uv` 可以一并运行 SDK 和 WebSocket 测试。

```bash
uv run --no-project --with anthropic --with openai --with "websockets>=15" python -m unittest discover -s scripts/fake_server/tests
```

没有 `uv` 时可直接运行 `python -m unittest discover -s scripts/fake_server/tests`。缺少可选依赖的测试会跳过。

## 启动 Fake Server

手动测试时，在第一个终端启动服务并保持运行。

```bash
python -m scripts.fake_server --port 8787 --style openai --write-config .tmp-fake-codex-home
```

服务默认监听 `127.0.0.1:8787`。要测试 Anthropic Messages，把 `--style openai` 改为 `--style anthropic`。`--write-config` 会覆盖指定目录中的 `config.toml`，请使用测试专用目录。

## 让 Codex 连接测试环境

在第二个终端进入仓库根目录，将 `CODEX_HOME` 指向刚生成的配置目录。部分场景会修改文件或执行命令，下面用 `-C` 指定临时工作目录。

**Windows PowerShell**

```powershell
$env:CODEX_HOME = (Resolve-Path .\.tmp-fake-codex-home).Path
$work = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
.\target\debug\codex.exe -C $work.FullName
```

**Bash / Zsh**

```bash
export CODEX_HOME="$PWD/.tmp-fake-codex-home"
./target/debug/codex -C "$(mktemp -d)"
```

## 手动测试

在 Codex 输入框发送 `echo hello`。第一个终端出现 `scenario=echo` 且 Codex 收到回复，就说明已连接本地服务。

| 输入 | 验证内容 |
| --- | --- |
| `help` | 查看可用测试场景 |
| `edit` | 在临时工作目录中编辑文件 |
| `approval` | 新建 `fake_approval_<随机编号>.txt`，随即请求删除，检查审批弹窗和响铃 |
| `approval slow` | 写入成功后等待 5 秒再请求删除，期间切到其他窗口，检查后台系统通知和 Windows 倒计时 |
| `bg-yield` | 等待后台任务完成并接收通知 |
| `subagent` | 同时启动前台和后台子代理 |
| `ultracode` | 两个代理并行检查，第三个代理复核结果 |
| `ultracode slow` | 运行期间输入 `/workflows`，在全屏界面测试暂停、恢复、跳过和重启 |
| `ultracode kill` | 自动停止工作流并检查停止通知 |

审批测试需要可写的临时工作目录，并保留删除审批。若写入也需要审批，先允许创建文件。拒绝删除或等待超时会保留文件。可在 `/config` 中分别切换 `Approval bell` 和 `Native approval notifications` 后重复测试。

测试结束后，退出 Codex 并关闭第二个终端，临时设置的 `CODEX_HOME` 随之失效。在第一个终端按 `Ctrl+C` 停止服务。
