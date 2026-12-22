# Rust 原生插件和动态工具

这里有两个独立的 Rust 动态库。常规示例使用已发布的 `rpi-plugin-sdk 0.31.0` 构建。动态工具示例需要带 `register_tool_live`、`update_tool_live` 和 `unregister_tool_live` 的配套 SDK 和原生运行时。公开版 rpi 1.4.0 缺少这些槽位，加载时会跳过动态工具示例，常规钩子仍能工作。

通过目标会话的原生扩展资源加载用户信任的构建。动态库具有所在进程的系统权限。安装面板或为后台脚本授权不会自动加载原生库。下列测试仅在临时目录内用 `--extension` 加载示例。

## 常规钩子

[常规示例](src/lib.rs) 用 [Hooks](../../crates/foundation/work-plugin-api/sdk/native_hooks.rs) 注册优先级、系统提示变换和成功结果变换，用 [Agent](../../crates/foundation/work-plugin-api/sdk/native_agent.rs) 处理会话事件和工具审批。两个模块都可通过 `#[path]` 引入独立插件。将每次注册的状态交给 `native_agent::register(api, agent)`，把非零错误原样返回给加载器。

| Rust 入口 | 行为 |
|---|---|
| `Agent::observe` 的 `Started`、`Changed`、`Closing` | 接收原生会话启动、信息变化和关闭通知。每个注册实例有自己的句柄，关闭只回收本实例 |
| `BeforeRequest`、`AfterResponse` | 只投递提供者、模型和停止原因。原始事件可能包含密钥、请求头或消息，封装不会把这些字段转给观察者 |
| `BeforeCompact`、`Compacted` | 分别表示压缩请求和已写入压缩结果。拒绝或取消压缩时不应假定会有完成通知 |
| `ToolFinished`、`TurnFinished`、`Settled` | 提供工具结束、回合结果及运行结算通知。一次运行可能包含多个模型请求 |
| `Agent::approve` | 每次工具调用前检查工具名和 JSON 参数。拒绝、解析失败、审批期间关闭或处理器异常会阻止执行。返回 `true` 仍需通过其他授权检查 |
| `Hooks.prompt`、`Hooks.result` | 在原生 ABI 允许的范围内调整系统提示和工具返回的 `content` 或 `details` |

模型和压缩事件只供观察。回调应保持简短，注册关闭会阻止新的审批，已执行的外部操作不能回滚。示例在系统提示中加入简短写作要求，拒绝 `read` 的固定演示参数 `blocked.txt`，并为成功的读取结果添加标记。精确字符串匹配仅用于测试回调。设置 `PARAPI_EXAMPLE_TRACE=1` 可在标准错误中观察示例事件。

在仓库根目录运行以下命令。`rpi` 变量指向支持会话工具 RPC 的原生可执行文件。Linux 将 `.dylib` 换成 `.so`，Windows 使用不带 `lib` 前缀的 `.dll`。

```sh
cargo test --locked --manifest-path examples/work-plugin-native-hooks/Cargo.toml
cargo build --locked --manifest-path examples/work-plugin-native-hooks/Cargo.toml
hooks=examples/work-plugin-native-hooks/target/debug/libwork_plugin_native_hooks.dylib
python3 tests/e2e/plugin-native-hooks.py "$rpi" "$hooks"
```

## 运行中注册和撤销工具

支持范围见[原生工具动态注册需求与 Pi 能力对照](../../docs/architecture/rpi-live-tool-registration.md)。普通 RPC 会话可直接验证更新。支持审核的精确资源会话默认拒绝动态工具，首次申请后需用户确认授权，随后插件才可再次发布。

[动态工具示例](src/live.rs) 使用 [LiveTool](../../crates/foundation/work-plugin-api/sdk/native_live.rs)。每个实例持有自己的原生注册令牌和 `execute`、`poll`、`cancel`、`destroy` 回调，工具调用使用独立的 `ToolHandles`。`publish` 首次注册工具，再次调用时通过 `update_tool_live` 原子更新。更新失败时保留原绑定。若宿主已撤销该令牌，再次发布需要重新通过授权检查。`withdraw` 可以重复调用。宿主已经受理的调用仍需单独取消。会话清理时由运行时封闭该实例的工具表。

示例在会话启动时发布 `work_text_count`，统计文本中的 Unicode 标量数。第一轮运行结算后将输入上限从 256 调整到 32，第二轮结算后注销。模型只能看到会话已允许的工具。示例在调用前重新检查长度，旧签名不会自动转为新签名。

下面的 `native` 变量指向带动态注册接口的 pi-rust 源码目录。构建脚本在新目录生成独立的 Cargo 清单，直接依赖指定的本地 SDK，不改动 ParaPi 或常规示例的锁文件。实际运行时和 SDK 应来自同一构建。

```sh
out=$(mktemp -d "${TMPDIR%/}/work-native.XXXXXX")
python3 examples/work-plugin-native-hooks/build-live.py "$native" "$out/live"
live="$out/live/target/debug/libwork_native_live.dylib"
python3 tests/e2e/plugin-native-agent.py "$rpi" "$hooks" "$live" --catalog
python3 tests/e2e/plugin-live-access.py "$rpi" "$live"
python3 tests/e2e/plugin-native-agent.py "$rpi" "$hooks" "$live" --restricted
python3 tests/e2e/plugin-native-agent.py "$legacy_rpi" "$hooks" "$live" --legacy
```

联调仅使用本机回环地址上的模拟模型服务。它检查真正发出的请求、模型发起的工具调用、工具结果、旧签名拒绝、撤销、压缩及关闭。`--restricted` 只允许 `read`，`--legacy` 用公开版 1.4.0 检查缺少动态接口时的行为。

`--catalog` 通过 `get_available_tools` 的可选元数据检查参数变化。省略它的完整面板测试还要求 `sessionToolsVersion: 1`。`plugin-live-access.py` 使用独立配置验证 `only`、`none` 和同一会话重开时的授权隔离。通过桌面私有 IPC 复测时，可先构建 `work-node-service` 的 `realtime_client` 测试目标，然后运行下列命令，`test_binary` 指 Cargo 输出的测试程序。

```sh
LIVE_ACCESS_FIXTURE="$live" python3 tests/e2e/project-sessions.py "$test_binary" "$rpi" --ipc
```
