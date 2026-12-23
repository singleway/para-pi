# Fork 变更记录与上游同步指南

本文件记录 ParaPi fork（`singleway/para-pi`）相对上游（`pi-rust/rpi-work`）的**全部差异**，作为未来 `git merge upstream/main` 时的裁决依据。命名的细粒度规则（哪些 token 必须新品牌、哪些必须保留官方）见 [fork-naming.md](fork-naming.md)，本文件不重复，只记录变更清单、原因与合并裁决。

## Fork 基线

- **分叉点**：`79a6b172`（"Release WorkrPi v0.1.74"，分叉时即 upstream/main HEAD；截至 2026-12-22 上游无新提交）
- **fork 提交**（main 分支，旧 → 新）：

| 提交 | 说明 | 规模 |
| --- | --- | --- |
| `eca1057c` | 品牌改名：用户可见处 → ParaPi/para-pi/PARA_PI_*，官方身份保留 | 387 文件 |
| `2215c598` | rustfmt 修复（work-desktop 独立 workspace 的改名行宽） | 4 文件 |
| `53032b48` | 设置「关于」区块精简（移除捐赠/仓库/发布页入口） | 3 文件 |
| `350f09ab` | fork 变更记录与同步指南文档 | 2 文件 |
| `d5119f23` | 智能体设置页重构（CLI 路径 + Host 会话限制，移除检测/对话框/后端安装子系统） | 14 文件 |

- 相对上游总差异：**392 文件，+2453/−3245**
- 查看全部差异：`git fetch upstream && git diff upstream/main...HEAD`

## 变更分类与合并裁决

### 1. 品牌改名（用户可见 → 新品牌）

范围：UI 字符串、产品显示名、GitHub 自引用 URL（`singleway/para-pi`）、环境变量（`PARA_PI_*`）、Rust 标识符（`para_pi`）、bundle ID（`org.wscif.ai.agent.parapi.*`）、数据目录（`~/.rpi/parapi`）、CDN 前缀（`para-pi/releases`）、CLI 二进制（`para-pi`）、发布包名（`ParaPi-*`、`pi-para-cli-*`）、Android 包路径与 APK 名、MethodChannel（`para_pi/*`）、keychain/存储键。

**合并裁决**：上游新代码中用户可见的字符串按 fork-naming.md 第一张表替换；开发者文档/注释/测试描述保留上游官方措辞。

### 2. 官方身份保留（协议/契约/内置内容/外部生态）

线路 token、插件契约（`workrpi.host` 等）、内置 Package 内容、`rpi-agent-flow`/`rpi_hosts*`/`rpi-host-*`、外部 rpi-* 生态——全部与上游一致（零差异），规则详见 fork-naming.md 第二节。

**合并裁决**：取上游值，不改。

### 3. 曾误改、已还原为上游的项（现为**零差异**）

改名验证期间发现并还原（还原原因见 fork-naming.md 第二节第 1 条）：

- relay token 派生串 `workrpi-{scope}-v1:` 与 Caddy `.inc` 文件名/matcher（`scripts/ci/relay-access.py`、`apps/work-mobile/lib/src/node/relay_access.dart`）——桌面 Rust/手机 Dart/边缘三端共享，测试硬编码官方派生哈希
- FFI 符号 `workrpi_easytier_credentials`（`tools/review/smoke-easytier.py`）——官方 rpi-extension 构建库导出，不可改
- `crates/update/work-update/src/native.rs` 测试 fixture 的历史归档前缀 `rpi-work-{ver}-{target}`
- Dart 安全存储键 `workrpi-signaling-server-v1`
- `design/**` 原型目录整体（`check-structure.cjs` 有冻结哈希基线）

**合并裁决**：这些位置当前与上游相同；上游再改动时直接取上游值。

### 4. CI / workflows（fork 特有，合并时保留）

- `build.yml` 结构检查步骤追加：`node tools/review/check-fork-naming.cjs --strict`
- `build.yml` 3 处 + `work-mobile-ios.yml` 1 处：relay 校验改为 **`PARA_PI_RELAY_PASSWORD` 非空才执行**（fork 无官方边缘密码；iOS 侧用条件数组包裹）
- `build.yml` gpui 矩阵：`continue-on-error: ${{ github.ref_type != 'tag' && matrix.package == 'macos-arm64' }}` —— GitHub macOS arm64 hosted runner 容量事件（2026-12 中旬起持续，官方已确认内部调查；job 排队约 15 分钟未获 runner 即被取消，附 "not acquired by Runner" 注解）。非 tag 运行不被该腿阻塞（macos-x64 仍把关 macOS 代码路径）；tag 发版运行仍阻塞，保证 darwin-arm64 产物先验证后发布
- workflows 全部环境变量/密钥/变量名为 `PARA_PI_*`（`PARA_PI_RELAY_PASSWORD`、`PARA_PI_RELAY_SHA256`、`PARA_PI_UPDATE_METADATA_URL`、`PARA_PI_UPDATE_RELEASES_URL`、`PARA_PI_GPUI_DISTRIBUTION`）

**合并裁决**：保留 fork 的条件判断与 `PARA_PI_*` 命名；上游若新增 workflow 步骤，按 fork-naming.md 规则移植命名。

### 5. 更新签名密钥（fork 自签）

- `crates/update/work-update/update-public-key.txt`：已替换为 fork 自生成 ed25519 公钥（原值为上游公钥）
- 对应私钥：GitHub secret `UPDATE_SIGNING_KEY`；本机备份 `secrets/UPDATE_SIGNING_KEY.pem`（gitignored）
- `create-update-manifest.py` 构建时校验私钥↔内嵌公钥一致，不一致直接失败

**合并裁决**：上游若轮换其签名密钥，**不跟随**——保留 fork 的公钥值，否则 CI 签名与客户端验签不匹配。

### 6. 设置「关于」区块精简（`53032b48`）

- `apps/work-desktop/src/settings.rs`：`ABOUT_LINKS` 5 条 → 2 条（移除 捐赠/ParaPi 仓库/发布页）；「关于」导航搜索词清理；设置搜索测试删除「捐赠」用例
- `config/downloads.json`：删除 `PARA_PI_PROJECT_PAGE_URL`、`PARA_PI_DONATION_URL`；**保留** `PARA_PI_RELEASE_PAGE_URL`（更新区块「打开下载页」按钮仍消费）
- `crates/foundation/work-downloads/src/lib.rs`：`parse_url` 移除 donation 键特例

**合并裁决**：上游若改动关于区块，保留 fork 的精简结构（仅 RPI 宿主/RPI 扩展两条）；上游新增的链接类条目默认不引入，除非有产品决定。

### 7. 新增文件（fork 特有，上游不存在，永不冲突）

- `docs/fork-naming.md` —— 命名规则与冲突裁决表
- `docs/fork-changes.md` —— 本文件
- `tools/review/check-fork-naming.cjs` —— 不变量 + 品牌泄漏检查（CI 已接入）

### 8. `.gitignore`

- 追加 `/secrets/` —— 本机签名材料备份（Android keystore p12、keystore 密码、更新签名私钥），对应 GitHub secrets `ANDROID_KEYSTORE_BASE64` / `ANDROID_KEYSTORE_PASSWORD` / `UPDATE_SIGNING_KEY`，永不提交

### 9. 平台与本机环境（不在 git 内，同步时参考）

- GitHub 仓库 `singleway/para-pi`：**独立公开仓库**（重建，非 GitHub fork；已无 "forked from" 标记，合并上游完全依靠 git remote）
- 本地 remote：`origin` = singleway/para-pi，`upstream` = pi-rust/rpi-work
- GitHub secrets（3 个，值备份于 `secrets/`）：`UPDATE_SIGNING_KEY`、`ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`
- Daily release workflow：已在 GitHub 设置中禁用（发版 = 手动推 `v*` tag）
- tag `v0.1.74`：fork 首个发布（指向 `2215c598`）；上游也有同名 `v0.1.74` tag（指向其 `79a6b172`）——同名不同提交属正常现象。本地同名 tag 若被 `git fetch upstream` 覆盖，用 `git tag -f v0.1.74 2215c598` 恢复
- 本机工具链：rustup stable 1.100.1（曾损坏，已重装修复）；fvm Flutter 3.50.4 / Dart 3.14.4（旧 stable 3.44.7 已清理）
- 本机 `secrets/GITHUB_API_TOKEN`（600 权限，gitignored）：当前为 fine-grained PAT（单仓库）。实测 repo/Actions 读 200；**workflow rerun 端点族**（`actions/jobs/{id}/rerun`、`actions/runs/{id}/rerun`、`rerun-failed-jobs`、`check-runs/{id}/rerequest`）对 fine-grained 一律 403——官方文档仅列 OAuth/classic（`repo` scope）。代理重跑被取消的 job 需 classic PAT（`repo` 或公开仓库 `public_repo`），否则 UI 手动重跑；macos-arm64 容量事件已由第 4 节 continue-on-error 加固覆盖

### 10. 智能体设置页重构（`d5119f23`）

产品决定（2026-12-22 确认）：本 fork 只支持 rpi 后端，设置页不再做多后端检测/选择/安装引导。

新页面结构（`Section::Agents`，共两行）：

1. **CLI 路径行**（`Field::AgentBackend`，标签改为「CLI 路径」）：本机 rpi 可执行文件路径（自动检测显示，单击打开文件选择器手动指定）+ 节点连接状态（本机已连接/远程已连接/远程离线/未连接，圆点+文字）。
2. **Host 会话行**（`Field::RpiHost`，标签改为「Host 会话」）：最大会话数 + 闲置超时（秒）两个内联输入框 + **保存按钮**（保留显式保存；保存后仍弹「应用到已有会话？」确认）。

移除的内容：

- 「Host 高级设置」对话框（`rpi_host_modal`）及域名称/当前会话数字段（域名称保持默认值 "ParaPi"，存于 gpui-host.json）
- 「Host 模式」开关（用户确认移除；`enabled` 保持文件中的值，默认开启）
- 后端列表、单选默认智能体、逐后端检测状态、「重新检测 Agent」按钮
- 后端安装/测试/登录引导子系统：`agent_setup.rs` 从 404 行缩至 ~30 行（仅保留 composer 仍调用的 `open_backend_settings` 与 `note_agent_result`）；`InstallStatus`/`InstallFeedback::Cancelled`/`settings.setup`/`agent_backends` 等字段全部删除
- `Shell::read_agent_backends`（Node 侧同名方法保留，composer 的 agent 菜单仍在用）
- `config/downloads.json`：删除 `PARA_PI_ACP_GUIDE_URL`、`PARA_PI_NODEJS_PAGE_URL`、`PARA_PI_OPENCODE_PAGE_URL`（仅被已删除的安装引导消费）
- `composer/view.rs`、`composer_picker.rs`：`open_backend_settings` 去掉 backend 参数（3 处调用点同步）；modal 焦点/回车保存分支（`search.rs`、`composer.rs`）删除

新增的可测试纯函数（配套测试已入库）：

- `agent_cli.rs`：`node_status`（4 种连接形态）、`shorten_cli_path`（>32 字符截断为 `…/父目录/文件名`）
- `rpi_hosts.rs`：`parse_host_limits`（只校验数字形态，范围校验仍在 `Preferences::validate`）
- `rpi_hosts/control.rs`：`host_preferences_validate_boundaries`（max_agents 1..=256、area 规则边界）
- 设置搜索测试新增用例：`CLI 路径`→AgentBackend、`最大会话数`/`闲置超时`/`Host Sessions`→RpiHost

**合并裁决**：上游若改动智能体设置页/agent 安装引导，保留 fork 的两行结构；上游新增的后端相关代码先检查是否依赖已删除的 `Setup`/`read_agent_backends` 等符号，依赖则连同本节省略的部分一起取回或按新结构移植。`Field::AgentBackend`/`Field::RpiHost` 变体名保留（仅标签/搜索词/控件 id 变化），减少合并冲突面。

### 11. 网关注册登录门（`bd718c26`）

产品决定（2026-12-23 确认）：

- **强制登录**：启动时检查本机加密凭据，缺失则必须显示登录页（无跳过开关），登录失败停留在登录页直至成功
- **网关为默认**：网关注册为节点的保护性内置 provider；既有的自由 provider 管理保留
- **仅本机节点**：网关凭据只作用于本机节点；远程节点保持自身配置（远程连接时登录仍执行、key 存本机，但跳过 provider 注册）
- **地址走配置**：登录与 API 地址来自 `config/downloads.json` 默认值 + `settings.json` `gateway` 节覆盖，源码不硬编码

实现要点：

- 新增 `apps/work-desktop/src/gateway.rs`（fork 特有文件）：登录客户端（`POST {id,password}` → `{id,api_key}`）、模型列表客户端（`GET /models` + Bearer）、凭据存储（OS keyring 优先，`0600` 文件兜底，`Zeroizing` 持有 key、手写 `Debug` 屏蔽 key）、`Panel` 状态机、gate 全屏覆盖层、`register_provider`/`cleanup_provider`
- `config/downloads.json`：新增 `PARA_PI_GATEWAY_LOGIN_URL`/`PARA_PI_GATEWAY_BASE_URL`（默认 `https://py.uzz.edu.cn/v1/login`、`https://py.uzz.edu.cn/v1`）；`work_downloads` 成为 work-desktop 直接依赖
- `settings.rs`/`settings/file.rs`：`Preferences.gateway`（`loginUrl`/`baseUrl` 覆盖，空白视为未设置）+ validate 校验
- `shell.rs`：`Shell.gateway` 字段；`layout/workbench.rs`：gate 覆盖层挂载（`gateway_gate_active()` = 无凭据 + 运行时就绪 + 节点已连接；单元测试经 `cfg(test)` 绕过 keyring 保证确定性）
- 登录流程：login → save_account → register_provider（拉 `/models` → `UpsertWithKey` → `SetDefaultModel` 首个模型为默认）；任一步失败保留 gate 可重试，全链路幂等（网关按用户稳定发 key）
- 模型页：网关卡片置顶（`provider_cards` 稳定排序）；卡片管理视图只读（`open_provider_management` 对网关走 `Editor::Manage`）；「移除服务商」→「退出登录」（`provider_definition_actions`）；登出 = forget_account + `ClearCredential` + `RemoveConfig` + 回 gate
- 401 重认证：`composer_error.rs` 恢复分派——`Recovery::Credentials` 且当前会话 provider 为网关时走 `gateway_logout`（丢弃过期 key）回 gate，而非通用凭据编辑器
- provider id/name = `llm-gateway`：与用户自建 llm-gateway 服务同名的**线路/存储 token**，按品牌规则不套用 ParaPi 品牌
- 测试：gateway.rs 10 个单元测试 + 1 个 `ui-tests` 渲染测试（gate 覆盖/升起）+ settings gateway 校验/往返测试；HTTP 流程用本地 TcpListener 验证请求形态（`POST /v1/login` 请求体、`Authorization: Bearer`）

网关契约备忘（用户自建 llm-gateway，Rust 版，非 tridpt Node 版）：

- 登录请求字段为 **`id`**（非 username）；响应 `{id, api_key}`；403=账号密码错误；503=后端不可用
- `api_key` 按用户稳定（网关 sqlite 持久化），重复登录返回同一 key；用户 key `exempt:false`、`models:[]`（= 允许全部模型）；计费查 pyrepl PostgreSQL 余额（402）
- 生产 `https://py.uzz.edu.cn/v1/login` 曾对正确凭据返回 401（旧部署或 WSCIF WAF 未放行 `POST /v1/login`）——需重新部署 + WAF 白名单后方可联调

**合并裁决**：`gateway.rs` 为 fork 特有文件，上游不存在、永不冲突。上游若改动 `shell.rs`/`workbench.rs`/`settings*`/`provider_cards`/`provider_definition`/`composer_error`：保留 `Shell.gateway` 字段、gate 覆盖层分支、gateway 配置节与校验、卡片置顶排序、退出登录分支、401 重认证分支。上游若改动 provider 目录 API（`ProviderAction`/`ProviderMutation`/`ProviderEntry`/probe）：按新 API 适配 `register_provider`/`cleanup_provider`。上游若改动错误恢复分类（`classify`）：确认网关 401 文本仍命中 `Recovery::Credentials`，否则调整 `session_uses_gateway_provider` 分支的触发条件。

## 同步流程（汇总）

```bash
git fetch upstream
git merge upstream/main
# 冲突裁决：fork-naming.md 两张表 + 本文件各节「合并裁决」
node tools/review/check-fork-naming.cjs --strict
cargo fmt && cargo check --workspace --all-targets
cargo build --locked -p work-client --bin acp-fixture
WORK_SESSION_ACCESS_ACP_FIXTURE=$PWD/target/debug/acp-fixture cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
# work-desktop 是独立 workspace，必须单独验证（曾因遗漏此步导致 CI fmt 失败）：
cd apps/work-desktop && cargo fmt --check && cargo test --locked \
  && cargo clippy --locked --all-targets -- -D warnings
```