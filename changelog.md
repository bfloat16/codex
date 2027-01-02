# Changelog

## 1.1.8 (2027-01-02)

### 新增

- **子代理视图独立状态栏与 `Waiting` 同步**
  - 新增 `chatwidget/status_surfaces/agent.rs`，拆分 `FooterState` 为 `main` 与可选 `agent` 两个 `StatusLineState`：查看子代理时状态栏投影所选代理的模型、推理努力度、上下文与 token 统计（共享配额及同工作区 git/PR 信息），切回主线程立即恢复主线程最新实时状态。
  - 在查看实时子代理且缺少元信息时调用 `thread_read(id, false)` 补全 `model` 与 `reasoning_effort`（不恢复线程也不覆盖进行中 transcript）。
  - `yielding` 状态切换时刷新 status line，并将终端标题与状态栏的运行状态同步为 `Waiting`。
  - 新增测试 `status_line_follows_selected_agent_and_restores_live_main` 及配套快照。

### 优化

- **Footer 任务计数高亮样式**
  - 移除聚焦任务计数时的 `❯ ` 前缀，统一改为反色高亮（`Style::default().reversed()`），移除重复的 `panel_highlight_style` 辅助函数并同步更新 `agent_panel` 断言与 2 个快照。

### 修复

- 新建子代理视图时清空继承的 `token_info` 与 `reasoning_effort` 并回退名称至 `agent_type`，避免误显示主线程用量。
- 断线重连清空 `agent_views` 时同步重置 `viewed_agent_id` 与 `active_agent_label`。

### 维护

- 发行版号升级至 `1.1.8`。

## 1.1.7 (2027-01-02)

### 优化

- **统一后台等待指引**
  - 收口主代理与子代理的等待策略至 `TurnContext::background_wait_guidance`：主代理在仅剩等待后台结果时直接结束当前回合（报告到达后自动开启新回合），子代理仍单独调用 `yield`。
  - 在 `background_wait.rs`、`yield_work.rs`、`agent.rs`、`exec_command.rs`、`monitor.rs`、`mcp_tool_call.rs` 与 `workflow.rs` 中复用该指引，并同步精简 `models.json`、`default.md`、`prompts/src/agent.rs`、`shell_spec.rs` 与 `workflow.md` 中重复的静态说明。
  - 更新 `background.rs`、`interrupt.rs`、`workflow.rs` 与 `shell_spec_tests.rs` 中的提示词断言。

### 修复

- **TUI 展开块后自动对齐视口**
  - 新增 `PagerContent::scroll_to_item_bottom`，在展开工具组（`conversation_viewport.rs`）或文件变更（`file_changes.rs`）时先测量上方前缀并将展开项底部对齐视口底部，避免展开内容落在视口之外；新增快照测试 `expanding_scrolls_to_the_clicked_block_end_above_later_messages`。

### 维护

- 在 `AGENTS.md` 中新增 `Changelog Format` 章节，统一 `## X.Y.Z (YYYY-MM-DD)` 标题与按序选用的 6 个三级章节（`破坏性变更`、`新增`、`优化`、`修复`、`移除`、`维护`），规定无内容章节省略不写。
- 发行版号升级至 `1.1.7`。

## 1.1.6 (2027-01-02)

### 新增

- **Yield 等待状态展示**
  - 在 `ModelRequestProgressPhase` 中新增 `YieldStarted` / `YieldEnded`（同步更新 `app-server-protocol` JSON/TS schema 与 `app-server` 事件转发）。
  - `background_wait` 在真正挂起等待时才发送 `YieldStarted`，并在唤醒/取消时发送 `YieldEnded`（立即返回时不会闪烁状态条）。
  - TUI 在收到当前回合的 `YieldStarted` 时恢复可能被流式消息隐藏的状态栏，显示 `Codex · Waiting…` 并暂时替换计划标题、抑制 stall 与 thinking 动画；收到 `YieldEnded`、新请求或回合重置时恢复。
  - 新增 `yield_status_clears_on_wakeup_next_request_or_turn_reset`、`live_yield_restores_hidden_banner_and_interrupt_clears_it`、`yielding_temporarily_replaces_the_plan_title`（含快照）及 `immediate_yield_does_not_emit_wait_progress` 等测试。
- **底部任务计数与 `agent_panel` 聚焦整合**
  - 将原先独立的 `Background tasks · N active` 行合并进 footer 左侧的任务计数片段（如 `1 background shell` / `4 background tasks` / `Recent tasks`），支持点击、`↓` / `shift+↓` 聚焦及 `❯ ... (Enter to manage)` 高亮，任务清空时自动释放焦点；同步更新 5 个快照并新增 `narrow_shell_count_releases_focus_when_tasks_disappear`。
- **`/config` 新增动态 workflow 规模设置**
  - 当没有更高优先级配置层覆盖 `workflows.size` 且启用 ultracode 时，在配置菜单提供 `Dynamic workflow size` 选项（`unrestricted` / `small` / `medium` / `large`），持久化至用户配置并实时更新当前运行时配置；`Session::refresh_runtime_config` 按配置层优先级重新解析 `workflows.size`。
  - 新增集成测试 `workflow_size_refresh_changes_the_next_turn_tool_description` 与 TUI 快照 `dynamic_workflow_size_cycles_and_persists_typed_choices`。

### 维护

- 发行版号升级至 `1.1.6`。

## 1.1.5 (2027-01-01)

### 破坏性变更

- **统一 Windows 沙箱后端为 `elevated`**
  - 仅保留基于专用沙箱账号的 `windows.sandbox = "elevated"` 后端；旧的 `windows.sandbox` 别名与 `features.experimental_windows_sandbox` / `features.windows_sandbox` 开关统一映射到 `Elevated`，原有 `unelevated` 配置需更新为 `elevated`。
  - 同步更新 `app-server-protocol`（移除 `WindowsSandboxSetupMode::Unelevated` 及对应 JSON/TS schema）、`config.schema.json`、`deny.toml`、`Cargo.lock`、`codex doctor` 与 TUI 沙箱设置/重试弹窗及快照（新增 `windows_sandbox_prompts_tests.rs`）。

### 新增

- **Windows 沙箱默认 Shell 启动探测与回退**
  - 新增 `windows_shell_candidates` 与 `environment_selection::windows_shell::ShellProbe`，在 Windows `elevated` 沙箱本地会话中按 `Git Bash -> pwsh -> powershell -> cmd` 顺序实际启动探测并缓存已验证的 shell 与 PowerShell 版本；失败时在下一回合重试，且无可用 shell 时显式提示 `unavailable`。
  - 同步对齐 `<environment_context>` 的 `<shell>` / `<shell_version>`、工具说明（新增 `Pwsh` / `Cmd` / `Unavailable` 指引），并在已验证路径上跳过 PowerShell 二次回退；当继承环境变量存在 `SHELL` 且未显式覆盖时，随实际执行的 shell 程序同步更新。
  - 新增单元测试 `windows_shell_tests.rs`、集成测试 `crates/core/tests/suite/windows_sandbox_tests.rs` 与渲染测试 `sandbox_shell_change_updates_executable_and_version_together`。

### 优化

- **明确主代理与子代理的后台等待语义**
  - 拆分 `background_wait` 为 `ROOT_WAIT_REMINDER` 与 `SUBAGENT_WAIT_REMINDER`，并在 `models.json`、默认基础指令及 `agent` / `yield` / `monitor` / `exec_command` / MCP 工具提示词中说明：主代理在仅剩等待后台工作时可直接结束当前回合（报告到达后会自动开启新回合），子代理仍需单独调用 `yield`。

### 移除

- 移除 `codex-mxc-sandbox` crate、`mxc-sdk` 依赖、MXC 运行时接入以及 `unelevated` / legacy restricted-token Windows 沙箱后端（删除 `crates/mxc-sandbox`、`crates/sandboxing/src/windows_mxc.rs` 与 `crates/windows-sandbox-rs/src/unified_exec/backends/legacy.rs` 等）。
- 删除 6 个未被引用的旧版提示词文件（`crates/core/gpt-*.md` 与 `crates/core/templates/model_instructions/gpt-5.2-codex_instructions_template.md`）。

### 维护

- 补全 `crates/core/README.md` 标点并更新说明。
- 发行版号升级至 `1.1.5`。

## 1.1.4 (2027-01-01)

### 优化

- 统一精简 `agent`、`monitor`、`yield`、`exec_command` 与 `background_wait` 提示词中关于独立工作与单独调用 `yield` 的说明，补齐回归与集成测试。
- `ConversationViewport` 与 `PagerView` 引入惰性前缀布局（`deferred`）、`RecentLayouts` 行索引 LRU 缓存及稀疏 `tool_render_states` 追踪，避免滚动和切换视图时全量重排；`ScreenSnapshot::capture` 复用行缓冲。

### 修复

- **后台任务等待与协调**
  - 移除 `yield` 的 270 秒检查点限制，改为事件驱动持续挂起直到有报告、新输入或取消；新增 `WaitFor::BeforeCompletion`，确保子代理在首次 `TurnComplete` 前等待自己的后台命令、workflow、subagent 与 MCP 任务完成。
  - 新增 `InputQueue::background_waiters` 令牌，使子代理失速检测不会误判主动 `yield` 等待；子会话改用 `AgentControl::for_child_session`，避免子线程关闭时误杀父线程的兄弟 subagent。
  - 将 MCP 进度记录下沉至 `McpBackgroundTaskManager::event_sender`，确保无前端消费 `next_event` 的子代理也能收到进度与唤醒；`codex exec` 的后台工作检查纳入分页查询中的运行中 workflow。
- **Windows 无沙箱与 MXC 门控**
  - `codex-sandboxing` 与 TUI 仅在 `windows_sandbox_level != Disabled` 时启用/检测 MXC 沙箱；`ToolOrchestrator` 在 Windows 本地无沙箱且存在网络/受限读取策略时显式拒绝。
  - 新增 `exec_policy::read_only` 对 Git Bash 字面只读管道做逐段白名单放行，严格只读模式下注入 `GIT_OPTIONAL_LOCKS=0`，受限配置下跳过本地 `shell_snapshot` 预热。
- **TUI 控制字节与启动告警**
  - 修复 `ScreenSnapshot::capture` 附近一处裸 ESC 控制字节为 `'\x1b'`。
  - `--dangerously-bypass-deletion-approval` 与 `--dangerously-bypass-hook-trust` 在配置/会话告警间去重并单独展示为 notice，不再计入 `MCP startup issue` 或 `startup warning` 计数。

### 移除

- 清理内置提示词中已移除的 Plugins/Apps 引导，合并 `models-manager/prompt.md` 与 `protocol` 默认提示词并去除多处重复描述。

### 维护

- Release CI 支持在 `main` 上确实 bump 了更高版本 `VERSION` 时自动触发发布，保留手动 `workflow_dispatch`；同步更新 `AGENTS.md`。
- 发行版号升级至 `1.1.4`。

## 1.1.3 (2026-12-31)

### 修复

- **TUI `Shift+Tab` 权限模式切换**
  - 启动时若处于 `Read Only` + `on-request` 组合，首次 `Shift+Tab` 现能从当前可见的 `Read Only` 模式正确推进到下一模式；同时保留 `/plan` 保存模式时的严格精确匹配（通过 `ShortcutPurpose::{Cycle, SaveForPlan}` 区分）。
  - 提取 `permission_popups::profile_matches_preset` 与共享测试辅助模块 `chatwidget/widget_tests.rs`，并新增回归测试 `permission_shortcuts_tests.rs`。

### 维护

- 发行版号升级至 `1.1.3`。

## 1.1.2 (2026-12-31)

### 修复

- **TUI `Esc` 中断与回滚竞态**
  - `turn/interrupt` 仅作用于当前显示的 `turn_id`：不再在 `active_turn_interrupt_race` 时重试中断新唤醒的回合，不再在 `no active turn to interrupt` 时误调用 `ThreadBackgroundTerminalsClean` 清理后台终端，并在失败路径正确清理 `pending_interrupt_turn_id`。
  - 输出前按 `Esc` 恢复草稿时，若存在运行中的后台工作，不再触发 `RollbackOutputFreeTurnForPromptRestore`（仅恢复可编辑草稿）；并在分发回滚请求前二次校验无活跃回合、无运行中后台工作且 `latest_turn_id` 仍匹配目标回合。
  - 新增回归测试 `input_restore_tests.rs` 与配套快照。

### 维护

- 发行版号升级至 `1.1.2`。

## 1.1.1 (2026-12-31)

### 修复

- **前台中断与后台任务隔离**
  - 新增独立的 `tasks/interrupt.rs` 处理前台中断（`AbortScope::Foreground`），保留运行中的后台 shell、subagent、workflow 与 MCP 监控及其结果唤醒；仅在会话关闭、rewind 或硬终止时通过 `background_blocked` 屏蔽后台通知投递并终止全部进程。
  - 更新 `TurnAborted` 引导提示为后台任务仍可能继续运行并上报结果；补齐后台 shell、workflow 与中断交互的集成测试。
  - TUI 中断回合时不再将后台 shell 与后台 subagent 标记为失败或移出活跃列表，移除空闲状态按 `Esc` 清理后台终端的快捷行为与底部 `Esc to stop` 提示，并补齐快照覆盖。
- **模型切换与 Reasoning Effort 一致性**
  - `codex-core` 在显式调整 `effort`、切换模型或切换未携带 `reasoning_effort` 的协作模式时单次刷新 `configuration_update`。
  - TUI 提取 `model_catalog::effort_for_model` 统一模型切换与努力度滑块的级别解析，新增 `AppEvent::UpdateAllModesReasoningEffort` 在单次线程设置更新中同步 Default 与 Plan 模式，并在同步模型/Plan 推理设置时始终携带当前 `effort`。
  - `EffortSlider` 支持未移动光标时按 `Enter`/`s` 重新应用当前努力度，并安全处理空 `levels`。

### 维护

- **Windows Release 打包**
  - Release CI 改为直接下载并按 SHA-256 校验官方 `ripgrep 16.0.0` 二进制替代 Chocolatey launcher。
  - `scripts/package-release.ps1` 增加 Chocolatey/Scoop shim 解析与拒绝打包保护，并在目标平台与宿主机一致时执行 `rg --version` 冒烟检查。
- 发行版号升级至 `1.1.1`。

## 1.1.0 (2026-12-31)

### 新增

- **Workflows 与 Ultracode**
  - 新增独立的 `codex-workflows` QuickJS 运行时 crate（64 MiB 内存 / 512 KiB 栈 / 3s 超时 / 事件与子代理数量上限、仅编译校验、防符号链接与 reparse point 的脚本读写与原子保存）。
  - 新增 `workflow` 工具、`ultracode` 开关与关键词/token 目标（`+<N>k`）指令解析、嵌套调用策略校验（`allow` / `deny` / `named_only`）、以及按次确认且带阶段/脚本安全预览的审批流程（`require_approval`）。
  - 支持工作流暂停/恢复（复用已完成子代理结果）、单步重启/跳过、停止（中断运行中子代理并上报结果）以及结果回传；新增 `thread/workflow/{list,read,control}` RPC 与 `workflow/updated` 通知，同步更新 JSON/TS schema 与 `config.schema.json`。
- **TUI 交互与桌面通知**
  - `AgentPanel` 与 `/tasks` 支持混合展示并筛选/分组 workflow 与子代理，支持 workflow 详情树、脚本预览、保存冲突提示与实时更新；切换详情视图同步适配 workflow 运行节点。
  - 新增努力度滑块（`effort_slider.rs`），重构模型弹窗与 `ultracode` 底部入口及已保存 workflow 补全。
  - 新增跨平台原生系统桌面通知（Windows Toast / macOS `osascript` / Linux `notify-send`），支持审批倒计时、失焦过滤与环境隔离，避免在通知正文或脚本中注入敏感信息。

### 优化

- `/config` 对受限/禁用设置项改为只读并说明原因。

### 维护

- `scripts/fake_server` 新增 `ultracode` 场景及配套的 CLI/协议测试和文档说明。
- 发行版号升级至 `1.1.0`。

## 1.0.4 (2026-12-31)

### 优化

- 统一全屏设置与任务浏览器菜单的边距、终端背景色和底部快捷键换行/截断逻辑（新增 `bottom_pane/full_screen.rs`），对齐 `ConfigView`、`AgentsView`、`TasksView`、`AutoCompactConfigView`、`ExperimentalFeaturesView`、`StatusLineSetupView`、`TerminalTitleSetupView`、`ListSelectionView`、`MultiSelectPicker` 及 `stop_notice` 与光标定位。

### 修复

- 修复展开工具组在边缘空行和局部滚动时的背景渲染，保持消息间空隙为终端背景色并保留分隔符与超链接元数据。
- 修复点击展开工具组顶部留白区域仍触发折叠的问题。

### 维护

- 发行版号升级至 `1.0.4`。

## 1.0.3 (2026-12-31)

### 新增

- **思考展示与详情切换**
  - `app-server-protocol` 的 `ThreadItem::Reasoning` 新增可选 `durationMs` 字段，用于统一实时流与历史回放中的思考耗时（已同步 JSON/TS schema）。
  - TUI 将思考合并进活动分组（`Thought for ...`），将 `Ctrl+T` 改为就地切换会话详情视图（含内联终端临时 alt-screen 模式），切换时保持当前可见消息锚定。

### 修复

- 统一思考横幅与 reasoning 文本/摘要前景色（明暗主题与 ANSI 回退），显式覆盖 markdown 与换行子 span 样式。
- 修复手动 `/compact` 在 `turn/started` 重置横幅指标时丢失 `Compacting` 状态的问题。

### 维护

- GitHub Release 工作流升级 `actions/checkout`、`actions/upload-artifact`、`actions/download-artifact` 至原生 Node.js 24 版本。
- 发行版号升级至 `1.0.3`。

## 1.0.1 (2026-12-30)

### 新增

- **后台任务协调与 `yield` 工具**
  - 新增事件驱动的 `yield` 工具，并在后台任务移交队列期间通过 `background_deliveries` token 防止通知丢失或提前唤醒。
  - 在 `codex exec` 与回合结束检查中纳入运行中的后台 MCP 任务；精简并收紧后台子代理、shell、`monitor` 与 MCP 调用的提示词和工具描述。

### 优化

- 清理全仓 clippy 警告：为 `TurnInput::ResponseItem` 装箱、`FromStr` 补齐常用 ID/路径类型、去重 `windows_path_units`、替换 TUI 启动流程中的 `expect` 链，并简化 slash 命令、媒体恢复、MCP 启动状态通知等辅助接口。
- 将原有的单文件 `fake_llm_server.py`、`mock_responses_websocket_server.py` 与 `test_fake_llm_server_reasoning.py` 拆分为模块化的 `scripts/fake_server/` 测试包。

### 修复

- **Messages API 与 Responses 流处理**
  - 完善 `anthropic_style` 协议支持：自适应 thinking 与 `output_config`、基于 `max_context_window` / `context_window` 的自动 `context-1m-2025-08-07` beta header、远端按需 compaction（`remotev1` / `remotev2`，`compact-2026-09-04`）、live `web_search` 与引用回放、防冲突且满足 64 字符限制的工具名映射及 `tool_search`、`/messages/count_tokens` 与 `/responses/input_tokens` 计数接口。
  - 延迟派发 `tool_use` 直到 `message_stop` 正常结束，避免截断或非法响应触发副作用；区分 `stop_reason` 终态与 `thinking_tokens` 统计；处理 `assistant` 开头的 compaction 合并并对重复引用链接去重。
  - 修复流式前 HTTP / SSE / WebSocket 错误分类、`retry-after` 解析、不可重试错误的重试阻断、`image_generation_call` 的 `null` 结果解析、refusal 文本流式透传，以及未知回退模型的 `max_context_window` 限制。
  - 修复 `Persistent` 推理努力度在 Messages API 中被错误映射为 `"disabled"` 的问题，并在切换协议恢复会话时清理 provider 专有块。
- **TUI**
  - 修复 `AgentPanel` 窄屏与切换代理时的左槽对齐、提示截断、选中项可见性以及悬停状态残留。
  - 修复 `/status-line` 设置页在导航和缩放后未占满可用高度的问题。
  - 调整 `ask_user_question` 预览区隐藏行数提示样式为暗色（dim）。
  - 统一流式完成、回放和分页历史中的 reasoning 投影，避免重复拼接；支持工具组跨越仅 transcript 可见的 reasoning 节点进行折叠，并保持点击目标与实时预览一致。

### 维护

- Release CI 新增 `Changes since <prev_tag>`，逐行展示自上一个版本 tag 以来的 commit 链接和标题。
- 发行版号升级至 `1.0.1`。

## 1.0.0 (2026-12-30)

基于上游 Codex（当前兼容版本 `0.177.3`）的个人分支首个正式版本号。本版本开始将发行版号与上游兼容版号拆开维护：发行版号记录在根目录 `VERSION` 文件（打包时优先取 git tag），`Cargo.toml` 中的 `[workspace.package].version` 仅用于跟进官方接口和模型最低版本要求。

### 新增

- **子代理与后台任务**
  - 支持后台子代理、后台 shell、`monitor` 监控任务（命令输出 / WebSocket / MCP 进度）以及 MCP 任务管理。
  - 新增 `AgentPanel`（支持在主会话和子代理视图间切换，子代理视图独立隔离），以及 `/tasks` 查看运行中与历史任务、后台控制快捷键和退出前存在后台任务时的确认提示。
  - 后台任务完成后向主会话发送完成通知，主会话仅持久化子代理完成通知。
- **Rewind 与文件检查点**
  - 重做线程回退与文件检查点机制，支持回退历史和文件改动。
  - 支持跨越 compaction 和回合中途插话（steered prompt）进行回退。
- **多环境与远程执行**
  - 新增 `codex exec-server` 子命令、`--env` 环境选择（支持多环境）、跨系统远程工作目录，以及 `codex app-server` 子命令。
- **模型、协议与多模态**
  - 新增 Anthropic Messages API 支持（`anthropic_style`），并支持 OpenAI / Anthropic 加密与非加密模式下的完整 reasoning 回传。
  - 外置 `models.json` 到 `CODEX_HOME` 并支持自动发现默认目录；新增 `CODEX_HOME/models_modified.json` 覆盖配置与 `open_source` 模型锁定。
  - 支持音频输入（`--audio`、`view_audio`、`compact_audio` 和 TUI 附件）。
  - 对齐 `gpt-6.3-astra` 的 Persistent 推理回合预算与模型回退，新增 `/persistent` 命令。
- **交互与 TUI**
  - 用新的 `ask_user_question` 交互弹窗替换旧提问工具，放宽选项限制并支持部分作答。
  - 将 `/config` 升级为全屏分栏设置页，整合各模型独立的 auto-compact 阈值配置。
  - 状态栏与渲染更新：增加方向性 token 计数、thinking 状态、spinner 动画、重试倒计时、工具调用折叠、失败计数、局部 markdown 流式渲染，以及选区复制和 `Ctrl+C` 退出行为调整。
  - 支持 `Ctrl+G` 跨平台外部编辑器回退，以及订阅配额用尽重置后的自动继续（`auto_resume_on_usage_limit`）。
  - 对齐大输出持久化到磁盘的机制，并保留最近 3 轮 compaction 记录。
- **安全、权限与 Hook**
  - 集成 `microsoft/mxc`，对齐权限模式与文件删除确认流程，在删除审批弹窗中高亮命中的删除规则，无人值守时自动拒绝文件删除请求。
  - 新增 `--dangerously-bypass-deletion-approval` 和 `--disable-hooks` 参数。

### 优化

- **构建与运行性能**
  - 缩小 release 产物并加快链接速度：替换 starlark、移除 OTLP/gRPC、TLS 统一到 rustls，调整链接配置。
  - 优化大体积会话恢复速度，以及工具/历史回放性能。
  - 精简无用依赖与后台组件，降低维护和构建开销。
  - 收紧 `rollout`、`state`、`exec`、`tui`、`mcp` 退出时的 SQLite 关闭流程。
- **统一重复实现**
  - 统一 TUI 光标、菜单外观、强调样式、圆点、工具预览、显示宽度截断、子代理视图和字节格式化逻辑。
  - 清理并重构未使用的代码，将各 crate 下的 `tests/` 统一收拢到 `test/`。

### 修复

- 修复 OpenAI / Anthropic 加密与非加密 reasoning 的上下文 token 计算问题。
- 修复 `auto-compact` 重复计数导致过早触发，以及中断后一直卡在 `Waiting` 的问题。
- 修复子代理默认后台运行、子事件广播、视图水合与 token 统计不一致的问题；修复切换子代理时工具回放串扰的问题。
- 修复历史回放写入与清屏闪烁问题（改为在 `sync_update` 中原子缓冲与清理）。
- 修复 `shell` 参数为未知值或大小写不同时静默回退到 `cmd.exe` 的问题。
- 修复 `image_gen.imagegen` 因 JsonSchema 不支持 `maxItems` 导致失败的问题。
- 修复内置 OpenAI provider ID 区分大小写的问题。
- 修复远程 `--env` 在 `turn/start` 时丢失、复用 daemon 错误以及未选中环境未清理的问题。
- 修复 `app-server` 分页线程在返回 resume 游标前未持久化运行中线程的问题。
- 修复 `codex-home` / 默认 `models.json` 自动发现与轻量 usage/rate-limit API 恢复问题。
- 修复折叠工具组圆点在任务未运行时仍闪烁的问题。
- 修复 `file-checkpoint`、`mxc-sandbox`、`sandboxing`、`core`、`exec-server`、`windows-sandbox` 在 Windows / Unix 下的跨平台编译错误和警告。
- 修复 `zsh` 脚本未绑定变量、`package-release.sh` 可执行权限、`flat_tool_name` 及测试预期问题。

### 移除

- **移除废弃/不用的模块与代码**
  - 移除 `memories` 子系统（含 `memories_1.sqlite`、相关 RPC 和 TUI 界面）。
  - 移除 `codex mcp-server`、`gix`、多余后端扩展、`network-proxy` 运行时、`age` / `fluent`、feedback、废弃特性和无用 crate。
  - 移除遗留的 `apps` / `connector`、`plugins` / `orchestrator`、`codex_apps` 刷新管线、废弃 MCP 事件流、review 事件、旧 config 兼容垫片。
  - 移除失效的 `user_verification` watcher、`Config.tool_suggest`、重复配置加载、过期 `dead_code` 允许标记和重复的 Xcode 辅助代码。
  - 移除 TUI 中的多余残留、无用防御性代码以及 Astra 闪烁图标。
- **清理无效与过时测试**
  - 删除已移除功能（Apps、Plugins、Marketplace、Code Mode 等）的测试、静态预设测试、写死旧模型名的测试以及受限/过期快照。
  - 核心后端测试只保留纯内存测试并清理编译警告。

### 维护

- 独立发行版号 `VERSION`（`1.0.0`），CLI / TUI / `codex exec` / `codex doctor` 统一显示发行版号，`codex doctor` 同时列出上游兼容版号。
- 新增 `scripts/package-release.ps1` 与 `scripts/package-release.sh` 打包脚本，优先读取 git tag 版本，其次读取 `VERSION` 文件。
- 新增仅手动触发（`workflow_dispatch`）的 GitHub Actions 发布工作流，支持 Windows / Linux / macOS 三端打包并发布到 Release，同版本重复运行直接覆盖对应 Release 与资产。
- 升级 Rust 工具链至 `1.101.0`，补充并重写 `README.md` 与配置说明文档。
