# Rust 原生插件在会话中动态注册工具

核对日期为 2026-12-22。本文面向 pi-rust 运行时维护者和 ParaPi 的 Rust 插件作者。

**原版 TypeScript Pi 和当前 pi-rust 主线都支持会话运行中新增、更新和撤销工具。** 已发布的 rpi 1.4.0 仍只支持插件初始化时直接注册工具。如果工具名、参数结构和执行函数在启动前就已知，继续用 `register_tool` 即可。需要在会话启动后发现工具，或在同一会话中改变定义、撤销工具时，应使用带 live tool ABI 的新运行时和 SDK。

例如，MCP 服务器连接成功后才返回 `tools/list`，随后又通过 `notifications/tools/list_changed` 通知增删。希望模型直接看到各工具的名字、描述和参数，并在服务断开后停止调用，就需要动态注册。若模型只需调用固定的 `mcp_list` 和 `mcp_call`，插件可以自行维护列表，现有版本即可使用。

## 原版 Pi 有哪些能力

以 [Pi v1.10.0 的官方扩展文档](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/docs/extensions.md#L1582-L1594)为准。[官方示例 dynamic-tools.ts](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/examples/extensions/dynamic-tools.ts) 在 `session_start` 注册 `echo_session`，还允许用户通过 `/add-echo-tool <name>` 临时新增工具，整个过程无需 `/reload`。

| 操作 | TypeScript Pi v1.10.0 | Rust rpi 1.4.0 已发布版 | 当前 pi-rust 主线 |
|---|---|---|---|
| 加载时注册 | `pi.registerTool(definition)` | `register_tool`、`register_tool_with_wake` | `register_tool`、`register_tool_with_wake` |
| 启动后新增定义和执行函数 | 可以在会话事件或命令回调中调用 `pi.registerTool()` | 不支持 | `register_tool_live`、`replace_live_tools` |
| 更新已有定义 | 同一扩展按名称再次注册会替换定义并刷新目录 | 不支持 | `update_tool_live` 或批量替换，成功时原子刷新目录 |
| 调整模型可见范围 | `pi.getAllTools()` 查看目录，`pi.getActiveTools()` 与 `pi.setActiveTools()` 管理激活集合 | `GetActiveTools` 与 `SetActiveTools` 管理已注册工具的选择 | 同样支持，并提供工具来源、暴露方式和审核状态元数据 |
| 从注册表移除单个工具 | 该版公开 `ExtensionAPI` 未提供 `pi.unregisterTool()`。停用只改变激活集合 | 不支持 | `unregister_tool_live` 或批量替换 |
| 精确资源会话 | 由扩展和资源策略共同决定 | 没有 live tool 审核 | `default` 可请求用户审核，`only` 和 `none` 保持封闭 |

原版 [loader.ts](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/src/core/extensions/loader.ts#L310-L322) 将工具写入扩展自己的名称映射并调用 `refreshTools()`。[AgentSession](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/src/core/agent-session.ts#L3742-L3840) 重建工具目录并应用允许范围和激活策略。`defaultActive: false` 可让工具初始保持未激活。工具出现在目录中、向模型声明、允许实际执行是三个不同的判断。`setActiveTools()` 不能代替撤权，尤其要注意 [codemode 和 deferred 的调用规则](https://github.com/earendil-works/pi/blob/v1.10.0/packages/coding-agent/docs/extensions.md#L1925-L1955)。

## Rust 版当前状态

v1.4.0 的[工具注册入口](https://github.com/bigfish1913/pi-rust/blob/v1.4.0/crates/rpi-extensions/src/lib.rs#L400-L490)依赖加载期间的线程局部上下文。`rpi_plugin_register` 返回后，插件不能继续使用这条旧路径发布工具。

这项能力已经在 pi-rust 主线完成。核对的主线提交为 [`b665ac1d6`](https://github.com/bigfish1913/pi-rust/commit/b665ac1d6675692acb20d37c4ba590f2a5ee7444)，包含 #707 以及后续集成。公开发布版仍是 [v1.4.0](https://github.com/bigfish1913/pi-rust/releases/tag/v1.4.0)，所以用户需要使用包含这些提交的新构建，插件 SDK 和宿主运行时也必须来自同一套构建。

| 层次 | 状态 | 负责的行为 |
|---|---|---|
| `rpi-plugin-sdk` | [#705 已合入](https://github.com/bigfish1913/pi-rust/pull/705) | 追加 live tool 注册、更新、批量替换和注销 ABI，保留旧结构体偏移 |
| `rpi-extensions` | [#706 已合入](https://github.com/bigfish1913/pi-rust/pull/706) | 维护每会话动态工具表，核验实例、名称、容量、来源和生命周期 |
| `rpi-cli`、`rpi-harness` | [#707 已合入](https://github.com/bigfish1913/pi-rust/pull/707) | 在运行中刷新工具目录，保留内置工具、用户选择、控制端工具和旧调用隔离 |
| ParaPi 集成 | 已完成 | 普通会话动态更新、精确资源审核、撤销、重启隔离、MCP direct/deferred/自动发现和 CodeMode 已联调 |

配套的 [pi-rust #721](https://github.com/bigfish1913/pi-rust/pull/721) 已将动态工具、会话工具、执行钩子、事件、服务和命令集成到验证分支。`rpi-extension` 的 [MCP live exposure #561](https://github.com/pi-rust/rpi-extension/pull/561) 也已合入主线，支持 direct、deferred、CodeMode、自动发现和精确会话审核。

需要注意版本边界。单独更新插件的 Cargo 依赖不能给已经安装的旧 rpi 增加宿主回调。ParaPi 不应通过任意原生 RPC 模拟插件注册，应该检查运行时能力并在旧版上回退到固定工具入口。

v1.4.0 已有 [RPC `configure_external_tools`](https://github.com/bigfish1913/pi-rust/blob/v1.4.0/crates/rpi-cli/src/modes.rs#L3917-L3995)，允许控制端在符合条件的空闲会话配置外部工具，由控制端处理执行。这条 RPC 与原生动态库注册不同，不能让插件在 `rpi_plugin_register` 返回后提交自己的 Rust 函数指针。

## 原生实现约定

1. **注册和归属**。插件在初始化时保存本次注册的 `PluginApi` 副本，按 `struct_size` 和可选槽位探测能力。由 SDK 的 `register_tool_live` 传入名称、描述、JSON Schema、`execute`、`poll`、`cancel` 和 `destroy`。成功返回正整数令牌，归当前会话中的注册实例所有。跨线程调用使用宿主提供的 `user_data`，不能依赖只在加载期间存在的线程局部上下文。
2. **刷新与可见性**。宿主合并动态工具时只替换此前由同一注册表提供的对象。保留内置、静态扩展和控制端工具，遵守 `--tools`、`--exclude-tools` 和用户已停用的选择。启动装配结束时补一次同步，避免漏掉较早的注册。下一次运行使用新目录，进行中的运行保持已取得的工具快照。注销后，快照中的旧引用也必须拒绝发起新调用。
3. **更新和撤销**。`unregister_tool_live` 使用令牌注销。当前 ParaPi 的 [LiveTool 封装](../../crates/foundation/work-plugin-api/sdk/native_live.rs) 首次注册后通过 `update_tool_live` 原子更新，成功时换用新令牌，定义校验失败或更新槽位缺失时保留原令牌。已被宿主撤销的令牌无法更新，下一次发布重新核验授权。相同名称不能证明是同一个工具。已受理的调用按原有取消和清理流程结束，每个句柄只销毁一次。重载、卸载和会话关闭后旧令牌失效。
4. **权限边界**。注册成功不能授予新的执行权限。调用时再次核验工具归属、当前允许范围、参数和审批状态。插件不能注销其他实例的工具。自动降级时保留原授权范围，不能为了启用动态工具而自动移除精确资源配置或启用已停用工具。

[SDK 错误码](https://github.com/bigfish1913/pi-rust/blob/b665ac1d6675692acb20d37c4ba590f2a5ee7444/crates/rpi-plugin-sdk/src/lib.rs#L2458-L2471)中，`-1` 表示宿主不支持，`-2` 为定义无效，`-3` 为重名，`-4` 为容量耗尽，`-5` 为会话封闭或注册实例已失效等不可用状态，`-6` 为未知或已移除的令牌。按失败原因处理，避免循环重试。当前[注册表实现](https://github.com/bigfish1913/pi-rust/blob/b665ac1d6675692acb20d37c4ba590f2a5ee7444/crates/rpi-extensions/src/live_tools.rs#L29-L37)对每会话设置 128 个动态工具、单项 64 KiB、合计 512 KiB 的定义上限。

## ParaPi 的会话与审核边界

精确资源会话根据工具策略分为三类。

- `only` 和 `none` 始终封闭动态工具表，不能通过插件扩大工具范围。
- `default` 会话在宿主支持 `liveToolReview` 时允许插件提交候选名称，用户审核后才允许对应注册实例发布工具。
- 普通会话不需要额外审核，但仍受当前工具白名单、插件来源、注册实例、名称冲突、参数校验和容量限制约束。

[普通创建路径](../../crates/node/work-node-runtime/src/workspace.rs#L1170-L1199)会读取项目默认资源。[受限会话和原生资源创建路径](../../crates/node/work-node-runtime/src/workspace/resources.rs#L1539-L1602)传入明确资源选择并保持原有约束。审核不会改变资源声明、项目默认配置或已有工具权限。关闭会话、切换宿主、重启或撤销都会使旧授权和旧令牌失效。

ParaPi 后台脚本的 `work.tools.register` 由桌面通过 `plugins.tools` 和 `plugins.call_tool` 分发。Rust 原生工具直接进入 Agent 工具目录。两条路径各自执行授权检查。桌面面板的单工具调用 RPC 是独立能力，动态注册本身无需新增面板权限。

## ParaPi 的动态工具授权

ParaPi 当前主线已支持这套能力。运行时需要包含 #705、#706、#707 和后续 #721 的 pi-rust 构建，公开版 rpi 1.4.0 会回退到固定工具路径。#721 的合并提交为 [`0abf18ea9`](https://github.com/bigfish1913/pi-rust/commit/0abf18ea9)。

1. 打开本机已核验、工具策略为 `default` 的精确资源会话。仅在宿主回报 `liveToolReview: true` 时显示入口。`only` 和 `none` 始终封闭。
2. 插件尝试注册工具，或通过 `GetActiveTools` 的 `livePublication` 提交候选名。未授权时宿主仅记录名称。MCP 可先用 `mcp_list` 指定服务。启用 `autoDiscover` 的配套动态版插件也可以在后台申请。
3. 在会话能力概览的“动态工具授权”中刷新申请，核对扩展文件路径、工具名和状态。依次点击“允许”和“确认允许”。只授权此注册实例的对应名称，扩展可在这个名称下更新描述和参数。若使用 `deferred`，宿主同时提供仅搜索获准候选项的 `tool_search`。
4. 手动模式下重新发现工具。自动模式下，插件在观察到授权版本变化后重新发布。MCP 只提交获准的子集。列表分别显示未授权、待重新发现和已注册。注册成功后仍需遵守参数、调用审批和默认激活策略。
5. 点击“撤销”并确认后，宿主作废该令牌并刷新工具目录。已受理的调用可能完成。重新授权后需要再次发现。关闭、切换宿主或重启不会把授权交给另一个实例。项目默认值和持久资源声明保持不变。

本机桌面通过私有 `POST /api/v1/local/live-tool-access` 传递项目、会话、宿主标识和可选决定。节点核对现有运行实例、资源绑定及未决操作，不主动打开离线会话。宿主再核对注册实例、申请版本及名称。客户端拒绝远程节点，公共指令、浏览器观察者和插件面板不能使用这个写入入口。只允许空闲时新增授权。状态不明时先刷新，不自动重试。

这项授权控制原生工具进入 Agent 目录及后续调用。可信动态库本身仍有进程权限。MCP 固定入口 `mcp_call` 受原有 `toolPolicy` 管理，撤销单个动态名称不会禁用固定入口。

## 验收与复现

| 场景 | 通过标准 |
|---|---|
| 新增与调用 | 启动后注册无需重载，后续模型请求中出现真实定义，模型能调用并收到结果 |
| 更新与撤销 | 新参数约束生效，旧签名请求被拒绝，注销后模型请求不再声明该工具，旧引用不能重新执行 |
| 选择与隔离 | 仅允许 `read` 的会话不增加工具。精确资源会话默认拒绝，显式授权只开放已确认的实例和名称。其他插件不能删除本实例的工具 |
| 并发与退出 | 重载和关闭后旧令牌失效，进行中调用的取消和销毁各遵守原有回调约定，其他会话继续工作 |
| 旧版兼容 | 使用旧运行时加载动态示例时明确报告不支持，常规钩子仍可工作，工具范围保持原样 |

ParaPi 已有 [Rust 示例、构建步骤及测试命令](../../examples/work-plugin-native-hooks/README.md)、[真实动态工具联调脚本](../../tests/e2e/plugin-native-agent.py) 和 [精确资源授权测试](../../tests/e2e/plugin-live-access.py)。当前主线已验证普通会话的原子更新、旧令牌失效、`only`、`none`、`default` 审核、撤销、重启隔离、MCP direct/deferred、自动发现和 CodeMode。公开版 1.4.0 仍只能验证固定工具回退。

在回环模拟模型联调中，首轮模型请求与工具结果回传请求的长度上限都是 256，下一轮变为 32，再下一轮工具消失。旧版和 `--tools read` 用例均未向模型声明该工具。`--restricted` 参数验证的是 CLI 工具白名单。精确资源封闭和 `default` 审核由当前主线的 live tool review 用例覆盖。上述联调不能证明所有远程节点都支持动态工具，旧版运行时仍会回退到固定工具。
