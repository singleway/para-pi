# Fork 命名约定（ParaPi）

本仓库是官方 `pi-rust/rpi-work`（WorkrPi）的独立发布 fork（`singleway/para-pi`），需要持续合并上游更新。为把合并冲突控制在最小、且让冲突裁决有唯一依据，命名遵循一条总规则：

> **用户可见 → 新品牌（ParaPi / para-pi / PARA_PI_*）；用户不可见（协议、契约、内置内容）→ 保留官方名。**

合并冲突时按下面两张表裁决，不要凭感觉改。相对上游的完整变更清单、分类合并裁决与同步流程见 `fork-changes.md`（开发机本地文件，不入库；命名规则以本文件为准）。

## 一、必须使用新品牌（用户可见）

| 类别 | 值 |
| --- | --- |
| 产品名 / 显示名 | ParaPi |
| 本仓库引用 | `singleway/para-pi`（不再是 `pi-rust/rpi-work`） |
| CLI 包名 / 二进制 | `pi-para-cli-*` / `para-pi`（源码 `apps/work-cli/src/para-pi.rs`） |
| 环境变量 | `PARA_PI_*`（替代 `RPI_WORK_*`） |
| Rust 标识符 | `para_pi`（替代 `rpi_work`） |
| Bundle ID / URL scheme | `org.wscif.ai.agent.parapi.*` / `parapi://` |
| 应用包 | `ParaPi.app` / `ParaPi.exe` / `ParaPi-<platform>-<arch>` 发布包 |
| 数据目录 | `~/.rpi/parapi` |
| CDN 前缀 | `para-pi/releases`（与上游共享 CDN，避免同名 tag 冲突，属功能性改名） |
| Android Kotlin 包 | `org/wscif/ai/agent/parapi` |
| 工具归档 | `tools/review/archive/para-pi-worker-command.cjs` |

## 二、必须保留官方名（用户不可见）——合并时取上游值

1. **线路/协议 token**（跨进程、跨设备、与官方服务交互）：
   `/workrpi/v1/bridge`、`/workrpi/v1/data/`、`rpi-work-qr`（含 `-mac`、`-keystream`）、`rpi-work-node-auth`、`workrpi-invitation`、`workrpi-device-v1`、`\\.\pipe\workrpi-*`、`rpi-work-theme`、`/.well-known/rpi-work-entry`、`workrpi-update.json`（含 `.sig`）、`workrpi-commit`、`x-rpi-workspace-version`、资源门户目录标签 `"workrpi"`（界面显示名称仍为 ParaPi）。
   与**外部官方库/服务**共享的契约同样不可改：relay token 派生串 `workrpi-{scope}-v1:{password}`（桌面 Rust、手机 Dart、边缘生成脚本 `scripts/ci/relay-access.py` 三端一致，`tests/unit/test_relay_access.py` 与 `apps/work-mobile/test/relay_access_test.dart` 硬编码了派生哈希）；Caddy 片段文件名 `workrpi-{bridge,data}.inc` 及其中的 matcher 名；官方 rpi-extension 构建的 EasyTier SDK 导出的 FFI 符号 `workrpi_easytier_credentials`（`tools/review/smoke-easytier.py` 按符号名 ctypes 调用）。
2. **插件契约**（官方插件依赖，改了旧插件就失效）：
   `HOST_SLOT_OWNER = "workrpi.host"`（`crates/foundation/work-plugin-api/src/slots.rs`）、`workrpi-resource://` scheme、`workrpi-icons.json`、钥匙串服务 `com.pirust.workrpi.plugin-bearer.v1`、远程会话缓存/重连钥匙串服务 `com.pirust.rpiwork.transcript-cache.v1` 与 `com.pirust.rpiwork.node-resume`、插件目录 `workrpi/{id}` 与 `workrpi-{id}`。
3. **内置 Package 身份与内容**（`bundle()` 的 sha256 覆盖清单与源码，改动会导致已安装记录摘要不匹配，资源修复策略是“显式修复、绝不覆盖”）：
   包名 `rpi-work-base` / `rpi-work-developer`、作者 `"RPI Work"`、提示词 `# RPI Work base`、技能描述 `in RPI Work.`、来源串 `RPI Work shipped …`。
4. **功能与模块名**：`rpi-agent-flow`（feature id 及相关文档）、模块 `rpi_hosts*`、设置键 `rpi-host-*`、`--rpi-work-host-supervisor`、`.workrpi-host`、线程名 `work-rpi-host`。
5. **开发期名称**：`rpi-work-extension-demo`、`rpi-work-development-tools`、UA `rpi-work-updater` / `rpi-work-plugin-catalog` / `RPI-Work-Android-Updater`、临时目录前缀 `.rpi-work-*`、git 提交信息 `commit from RPI Work`。
6. **外部官方生态**（不属于本仓库，永远不改）：
   `rpi-package`、`rpi-http`、`rpi-web`、`rpi-plugin-sdk`、`rpi-node*`、`rpi_extcore`、`rpi-mess`、`rpi-cli`、`rpi_acp-*`、`--rpi-bin`、`RPI_PACKAGE_DIR`、`RPI_HTTP_CONFIG`、`pi-rust/rpi-extension`、`rpi-net.bigfisharc.cn`、`rpi-plugins` 索引、图标资源（`rpi-256.png` 等）、`rpi-workflow`、`rpi-worktree-review`、`rpi-attachments`（草稿信封格式）、`native.rs` 中 `RPI Work.app` 历史归档布局。
7. **历史解析正则**：`scripts/ci/daily-release.py` 的 `Release (?:ParaPi|WorkrPi|RPI Work) v…` —— 解析 git 历史，三种旧名都必须保留。

## 三、保持不变（降低冲突面）

- `work-*` crate 与目录名（`work-cli`、`work-core`、`work-desktop`、`examples/work-plugin-*`、engines 的 `"work"` 键、`work_mobile`）。
- 领域词：`Profile::Work`、`"Work basics"` 技能显示名、`"legacy Work tabs"`、许可证文本。
- 开发者文档（`README*`、`docs/**`、代码注释、测试描述）保留官方措辞，不做品牌替换。
- `design/**` 原型目录整体保持上游内容：`tools/review/check-structure.cjs` 对其中文件做冻结哈希校验（基线在 `tests/fixtures/baselines/prototype-review-baseline.json`），改动原型会导致结构检查失败。合并上游时 design/ 一般随上游自动一致，无需手动裁决。

## 四、合并上游的操作流程

```bash
git fetch upstream          # upstream = git@github.com:pi-rust/rpi-work.git
git merge upstream/main
```

冲突裁决：

1. 按第一、二张表逐行裁决：用户可见字符串取新品牌；协议/契约/内置内容取上游官方值。
2. 冲突解决时只做最小替换，不重排、不重构代码（重排会放大后续冲突）。
3. 合并完成后验证：

```bash
node tools/review/check-fork-naming.cjs   # 品牌泄漏 + 不变量检查（CI build.yml 也会以 --strict 运行）
cargo fmt && cargo check --workspace --all-targets
cargo build --locked -p work-client --bin acp-fixture
WORK_SESSION_ACCESS_ACP_FIXTURE=$PWD/target/debug/acp-fixture cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
# work-desktop 是独立 workspace，必须单独验证（曾因遗漏此步导致 CI fmt 失败）：
cd apps/work-desktop && cargo fmt --check && cargo test --locked \
  && cargo clippy --locked --all-targets -- -D warnings
```

以上与 CI（`.github/workflows/build.yml`）的主要门禁一致；另有 `examples/work-plugin-native-hooks`、`work-host` 特性测试等 CI 步骤，本地不必逐一复跑。

4. 检查脚本报出的泄漏项逐条对照本文档；确属官方身份的，把 token 加进脚本顶部的 `ALLOW` 列表。

## 五、其他注意事项

- `secrets/`（已 gitignore，仅本机）存放签名材料备份：`para-pi-android-release.p12`（Android release keystore，别名 `para-pi`）、`ANDROID_KEYSTORE_PASSWORD.txt`、`UPDATE_SIGNING_KEY.pem`（更新签名 ed25519 私钥）。分别对应 GitHub 仓库 secrets `ANDROID_KEYSTORE_BASE64`（p12 的 base64）、`ANDROID_KEYSTORE_PASSWORD`、`UPDATE_SIGNING_KEY`。丢失即失去对应签名身份，需异地备份。
- GitHub 仓库设置需提供 `PARA_PI_*` 变量/密钥（workflows 读取，如 `PARA_PI_RELAY_PASSWORD`、`PARA_PI_UPDATE_METADATA_URL`）。fork 不依赖官方 CDN（assets.bigfisharc.cn）：`RPI_RUSTFS_*`、`RPI_CDN_BASE_URL`、`PARA_PI_UPDATE_*_URL` 均可不设——更新源自动落到 `config/downloads.json` 内置的 GitHub Releases 地址，客户端更新检查自带 GitHub 回退。
- **更新签名密钥为 fork 自签**：`UPDATE_SIGNING_KEY`（GitHub secret，ed25519 PEM 私钥）由 fork 自行生成保管；公钥 `crates/update/work-update/update-public-key.txt` 保留 fork 值。**将来上游若轮换其签名密钥，不要跟随**——否则 CI 签名与客户端内嵌公钥不匹配，发布任务会失败（create-update-manifest.py 在构建时校验二者一致）。
- **relay 检查为条件执行**：workflows 中 `relay-access.py` 的调用以 `PARA_PI_RELAY_PASSWORD` 是否设置为准（fork 拿不到官方边缘 wss://rpi-net.bigfisharc.cn 的部署密码）。合并上游时若此处冲突，保留 fork 的条件判断；日后若获得密码，设置 secret + `PARA_PI_RELAY_SHA256`（密码的 sha256）即可恢复 Bridge 功能，无需改回 workflow。
- 旧 WorkrPi 安装不会自动更新到 ParaPi（数据目录不同），需用户手动迁移 `~/.rpi/workrpi` → `~/.rpi/parapi` 或重装。
- 中继、CDN 资源仓库、插件索引均使用官方设施，本 fork 不改动其内容。