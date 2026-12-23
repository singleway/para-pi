//! Fork 捆绑的资源门户白名单（portal whitelist）。
//!
//! 作用范围（严格语义，全部在名单激活时生效）：
//!
//! - 「设置 → 集成 → 资源目录 → 发现资源」（Discover）的**显示**与**新装**：
//!   过滤在节点侧执行（`work-node-runtime` 的 `workspace/portal.rs`），
//!   桌面 / 手机 / CLI / Web 所有客户端经节点查询时统一生效。
//! - 门户目录里 `kind == "plugin"` 的条目（Discover「全部」视图中的插件路标）：
//!   改按下方 `plugins` 名单匹配（见规则 6）。
//! - 桌面「插件」标签页的官方插件列表（门户插件页 + 发布索引回退列表）：
//!   按 `plugins` 名单过滤显示。
//! - 组件安装 API（`POST /components`，普通会话即可调用）：新装组件的
//!   `manifest.id` 必须在 `plugins` 名单中（已装组件的更新豁免）。
//!
//! # 修改白名单指南（只需编辑下方 `PORTAL_WHITELIST` 常量）
//!
//! - `enabled: true`  —— 严格白名单模式：**只有**下面列出的资源可见、可新装。
//! - `enabled: false` —— 关闭过滤，恢复上游行为（门户资源全部可见）。
//! - `categories` 里每个条目 = 一个类别：
//!   - `category`：门户目录中的类别字段原文（如 `"interface"`、`"workflow"`）。
//!   - `names`：该类别下允许的资源名列表。资源名 = 门户目录里的 `name`
//!     字段（全局唯一，跨类型不重名），照抄即可，例如 `"rpi-websearch"`。
//! - `plugins`：插件名单（见规则 6）。条目 = 插件 ID / 门户插件条目的名字，
//!   例如 `"job-scheduler"`。带 `pi-rust.` 遗留前缀的 ID 两种写法均可
//!   （检查时会自动尝试规范化形式，见 `canonical_plugin_id`）。
//!
//! 规则（严格语义，改动前请通读）：
//!
//! 1. 名单里**没有**的类别 → 整个类别不显示。
//! 2. 类别列出了、但资源名不在 `names` 里 → 该资源不显示。
//! 3. `names: &[]`（空数组）→ 该类别**整类隐藏**（合法写法，用于临时下架某类）。
//! 4. 社区资源（门户里 `official: false`，如 `rpi-mesh`）与官方资源**同样受
//!    名单管理**：初始名单已收录当前全部社区资源；门户此后新增的资源
//!    （官方或社区）都不会自动显示，须手动把名字加进对应类别的 `names`，
//!    下架则移除名字。
//! 5. 把 `enabled` 改成 `false` 即完全关闭过滤；激活状态下把 `categories`
//!    清空会让「发现资源」一屏空白（合法但请确认是有意为之）。
//! 6. **插件**（门户 `kind == "plugin"` 的条目、桌面「插件」标签页、组件
//!    安装 API）不看类别，只按 `plugins` 名单匹配名字/ID。初始名单 = 门户
//!    当前全部插件 + 发布索引中的官方插件；此后插件市场新增的插件不会自动
//!    出现，须手动把 ID 加进 `plugins`。插件名不要同时写进类别 `names`
//!    （底部单元测试会检查两表无重叠，避免歧义）。
//!
//! 豁免路径（不受白名单限制，属功能依赖而非“发现”）：
//!
//! - 已安装资源的**更新**（`PortalInstall.update` 非空）与已装组件/插件的
//!   重装/升级——名单变动不会卡死存量安装的升级。
//! - 全局↔项目间的**作用域复制**（`PortalInstall.copy`）——本地操作，不查门户。
//! - 「设置 → 模型」里安装 `rpi-provider` 的功能流程——走独立代码路径。
//! - 用户**本地导入**的插件 TAR（「导入插件 TAR」）——用户自有文件，不查市场。
//! - 节点控制级 API `POST /api/v1/local/plugins`——仅持节点控制凭据的调用方
//!   （桌面自身、属主脚本、e2e 夹具）可达，视为受信管理员路径。
//!
//! 实用信息：
//!
//! - 修改后**重新编译发版**才生效（fork 捆绑默认，无运行时配置入口）。
//! - 名字拼错 = 该资源永远不显示（编译期只保证结构合法，不校验拼写）。
//!   可对照门户核实现有资源名：`GET {RPI_PORTAL_URL}/api/packages`
//!   （默认地址见 `config/downloads.json` 的 `RPI_PORTAL_URL`）。
//! - 本文件底部的单元测试会校验名单结构（类别/资源名/插件名非空、无重复、
//!   无控制字符、插件名与类别名单无重叠），改坏结构时 `cargo test` 会报错。

use super::{PortalCatalog, PortalMeta, PortalPackage};

/// 门户目录中插件条目的 `kind` 字段原文（wire 协议值，门户与客户端共享，
/// 不可配置；见 `docs/guides/portal-resources.md` 的目录契约）。
pub const PLUGIN_KIND: &str = "plugin";

/// 一个类别及其允许的资源名单。
pub struct WhitelistedCategory {
    /// 门户目录中的类别字段原文（如 `"interface"`）。
    pub category: &'static str,
    /// 该类别下允许的资源名（门户 `name` 字段）；空数组 = 整类隐藏。
    pub names: &'static [&'static str],
}

/// 白名单策略本体。
pub struct PortalWhitelist {
    /// `true` = 严格白名单模式；`false` = 关闭过滤（上游行为）。
    pub enabled: bool,
    /// 插件名单（插件 ID / 门户插件条目名）；`kind == "plugin"` 的条目、
    /// 「插件」标签页与组件安装 API 只按本名单匹配（规则 6）。
    pub plugins: &'static [&'static str],
    /// 各类别名单（非插件条目按「类别 + 资源名」匹配）。
    pub categories: &'static [WhitelistedCategory],
}

// ══════════════════════════════════════════════════════════════════════
// ▼▼▼ 修改白名单：只改下面这个常量（规则见文件顶部的「修改白名单指南」）▼▼▼
// ══════════════════════════════════════════════════════════════════════

/// Fork 捆绑的门户白名单。初始内容 = 门户当前全部资源（官方 46 + 社区 11
/// = 57 项），按类别分组；社区资源同样受名单管理。门户新增资源（官方或
/// 社区）不会自动显示，须手动加名。插件（`kind == "plugin"`）不在类别
/// 名单里，统一由 `plugins` 名单管理。
pub const PORTAL_WHITELIST: PortalWhitelist = PortalWhitelist {
    enabled: true,
    // 插件名单：门户插件条目名 + 发布索引官方插件 ID（规范化写法）。
    // 「插件」标签页、Discover 插件路标、组件安装 API 都只认这份名单。
    plugins: &[
        "job-scheduler",
        "rpi-agent-flow",
        "session-trace",
        "token-usage",
        // 发布索引（rpi-plugins）中的官方插件；遗留 ID
        // "pi-rust.review-workbench" 会自动规范化为本名。
        "review-workbench",
    ],
    categories: &[
        WhitelistedCategory {
            category: "code-intel",
            names: &["rpi-lens", "rpi-codegraph", "rpi-edit-diagnostics"],
        },
        WhitelistedCategory {
            category: "integration",
            names: &[
                "rpi-acp",
                "rpi-http",
                "rpi-node",
                "rpi-mcp-adapter",
                "rpi-server",
                // 社区资源（official: false）
                "rpi-mesh",
                "rpi-computer-use",
            ],
        },
        WhitelistedCategory {
            category: "interface",
            names: &[
                "rpi-tui",
                "rpi-web",
                "rpi-voice",
                "rpi-ask-user",
                "rpi-im-message",
                "rpi-ui-adapter",
                // 社区资源（official: false）
                "rpi-webui",
                "jianjie-rpi-state",
                "rpi-freehand",
            ],
        },
        WhitelistedCategory {
            category: "models",
            names: &["rpi-provider"],
        },
        WhitelistedCategory {
            category: "observability",
            names: &["rpi-langfuse", "rpi-run-stats", "rpi-background-tasks"],
        },
        WhitelistedCategory {
            category: "other",
            names: &["rpi-help"],
        },
        WhitelistedCategory {
            category: "runtime",
            names: &[
                "rpi-codemode",
                "rpi-mcp-server",
                "rpi-mess",
                "rpi-a2a",
                "rpi-intercom",
                "rpi-office",
                "rpi-workflow",
                // 社区资源（official: false）
                "jianjie-rpi-notify",
                "jianjie-rpi-models-sync",
                "rpi-opencode-extras",
                "rpi-rtk",
            ],
        },
        WhitelistedCategory {
            category: "safety",
            names: &["rpi-permissions", "rpi-permission-gate"],
        },
        WhitelistedCategory {
            category: "web",
            names: &[
                "rpi-websearch",
                "rpi-webfetch",
                // 社区资源（official: false）
                "rpi-tavily",
            ],
        },
        WhitelistedCategory {
            category: "workflow",
            names: &[
                "rpi-todo",
                "rpi-subagents",
                "rpi-goal",
                "rpi-orchestrator",
                "rpi-plan-mode",
                "rpi-btw",
                "rpi-optchat",
                "rpi-devflow",
                "rpi-skills-rust",
                "rpi-skills-rpi",
                "rpi-skills-blogs",
                "rpi-skills-writing",
                // 社区资源（official: false）
                "rpi-swarm",
            ],
        },
    ],
};

// ══════════════════════════════════════════════════════════════════════
// ▲▲▲ 白名单常量到此为止；以下是策略逻辑，一般不需要修改 ▲▲▲
// ══════════════════════════════════════════════════════════════════════

/// 白名单是否激活（激活 = 严格过滤模式；关闭时一切透传）。
#[must_use]
pub fn active() -> bool {
    PORTAL_WHITELIST.enabled
}

/// 单个类别资源是否允许显示 / 新装（读取捆绑常量）。
#[must_use]
pub fn allows(category: &str, name: &str) -> bool {
    allows_in(&PORTAL_WHITELIST, category, name)
}

/// 纯函数核心：给定名单判断类别资源是否允许。未激活时放行一切；
/// 激活时严格匹配「类别 + 资源名」，未列出的类别/资源一律隐藏。
#[must_use]
pub fn allows_in(whitelist: &PortalWhitelist, category: &str, name: &str) -> bool {
    if !whitelist.enabled {
        return true;
    }
    whitelist
        .categories
        .iter()
        .any(|entry| entry.category == category && entry.names.contains(&name))
}

/// 插件是否允许（读取捆绑常量）。调用方对带遗留前缀的 ID 应同时尝试
/// `canonical_plugin_id` 规范化形式（见文件顶部指南规则 6）。
#[must_use]
pub fn allows_plugin(name: &str) -> bool {
    allows_plugin_in(&PORTAL_WHITELIST, name)
}

/// 纯函数核心：给定名单判断插件是否允许。
#[must_use]
pub fn allows_plugin_in(whitelist: &PortalWhitelist, name: &str) -> bool {
    if !whitelist.enabled {
        return true;
    }
    whitelist.plugins.contains(&name)
}

/// 按门户条目的 `kind` 分派：插件条目只认 `plugins` 名单，其余条目按
/// 「类别 + 资源名」匹配（规则 6）。Discover 过滤与安装校验共用本函数。
#[must_use]
pub fn allows_entry(kind: &str, category: &str, name: &str) -> bool {
    allows_entry_in(&PORTAL_WHITELIST, kind, category, name)
}

/// 纯函数核心：给定名单按 `kind` 分派判断。
#[must_use]
pub fn allows_entry_in(
    whitelist: &PortalWhitelist,
    kind: &str,
    category: &str,
    name: &str,
) -> bool {
    if kind == PLUGIN_KIND {
        allows_plugin_in(whitelist, name)
    } else {
        allows_in(whitelist, category, name)
    }
}

/// 过滤并本地重新分页：门户是服务端分页，严格模式下必须先取回全量、
/// 过滤、再按客户端请求的 `page`/`per_page` 切片，`meta` 全部按过滤后
/// 口径重建，保证 UI 的页码与总数一致。`page`/`per_page` 的合法性由
/// 调用方（`catalog_query`）先行校验；越界页返回空 items。
/// 插件条目（`kind == "plugin"`）按 `plugins` 名单匹配（规则 6）。
pub fn filter_and_repaginate(items: Vec<PortalPackage>, page: u32, per_page: u32) -> PortalCatalog {
    let allowed: Vec<PortalPackage> = items
        .into_iter()
        .filter(|item| allows_entry(&item.kind, &item.category, &item.name))
        .collect();
    let total = allowed.len() as u64;
    let skip = (page.saturating_sub(1) as usize).saturating_mul(per_page as usize);
    PortalCatalog {
        items: allowed
            .into_iter()
            .skip(skip)
            .take(per_page as usize)
            .collect(),
        meta: PortalMeta {
            total,
            page,
            per_page,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test policies are consts: `PortalWhitelist` carries `'static` slices,
    // so synthetic policies must be const-promoted like the bundled one.
    const LISTING: PortalWhitelist = PortalWhitelist {
        enabled: true,
        plugins: &["test-plugin"],
        categories: &[
            WhitelistedCategory {
                category: "web",
                names: &["rpi-websearch"],
            },
            WhitelistedCategory {
                category: "draft",
                names: &[],
            },
        ],
    };

    const DISABLED: PortalWhitelist = PortalWhitelist {
        enabled: false,
        plugins: &[],
        categories: &[WhitelistedCategory {
            category: "web",
            names: &["rpi-websearch"],
        }],
    };

    fn item(name: &str, category: &str) -> PortalPackage {
        PortalPackage {
            name: name.into(),
            version: "1.0.0".into(),
            kind: "extension".into(),
            repository: "https://example.invalid/repo".into(),
            build_mode: String::new(),
            name_zh: String::new(),
            name_en: String::new(),
            description: String::new(),
            description_zh: String::new(),
            description_en: String::new(),
            author: String::new(),
            category: category.into(),
            tags: Vec::new(),
        }
    }

    #[test]
    fn disabled_whitelist_passes_everything() {
        assert!(allows_in(&DISABLED, "web", "rpi-websearch"));
        assert!(allows_in(&DISABLED, "unknown", "community-tool"));
        assert!(allows_plugin_in(&DISABLED, "anything"));
        assert!(allows_entry_in(
            &DISABLED,
            PLUGIN_KIND,
            "workflow",
            "anything"
        ));
    }

    #[test]
    fn strict_semantics_hide_unlisted_categories_names_and_empty_categories() {
        // 名单内的资源放行。
        assert!(allows_in(&LISTING, "web", "rpi-websearch"));
        // 同类别下未列出的资源隐藏（严格语义）。
        assert!(!allows_in(&LISTING, "web", "rpi-tavily"));
        // 未列出的类别整体隐藏。
        assert!(!allows_in(&LISTING, "workflow", "rpi-todo"));
        // 空名单类别 = 整类隐藏。
        assert!(!allows_in(&LISTING, "draft", "anything"));
    }

    #[test]
    fn plugin_entries_match_only_the_plugin_list() {
        // 插件条目只认 plugins 名单（规则 6）：名单内放行……
        assert!(allows_entry_in(
            &LISTING,
            PLUGIN_KIND,
            "workflow",
            "test-plugin"
        ));
        // ……类别名单收录同名资源也不影响插件分派；未列出则隐藏。
        assert!(!allows_entry_in(
            &LISTING,
            PLUGIN_KIND,
            "web",
            "rpi-websearch"
        ));
        // 非插件条目仍按类别匹配，不受 plugins 名单影响。
        assert!(allows_entry_in(
            &LISTING,
            "extension",
            "web",
            "rpi-websearch"
        ));
        assert!(!allows_entry_in(&LISTING, "extension", "web", "other"));
    }

    #[test]
    fn bundled_whitelist_is_structurally_sane() {
        // 结构校验：改坏常量时这里先报错（拼写正确性由门户数据人工保证）。
        assert!(
            active(),
            "bundled whitelist should ship active; set enabled=false only to restore upstream behavior"
        );
        assert!(
            !PORTAL_WHITELIST.categories.is_empty(),
            "an enabled whitelist with zero categories empties Discover entirely"
        );
        let mut categories: Vec<&str> = Vec::new();
        for entry in PORTAL_WHITELIST.categories {
            assert!(
                !entry.category.is_empty() && !entry.category.chars().any(char::is_control),
                "category names must be plain non-empty strings"
            );
            assert!(
                !categories.contains(&entry.category),
                "duplicate category entry: {}",
                entry.category
            );
            categories.push(entry.category);
            let mut names: Vec<&str> = Vec::new();
            for name in entry.names {
                assert!(
                    !name.is_empty() && !name.chars().any(char::is_control),
                    "resource names must be plain non-empty strings in {}",
                    entry.category
                );
                assert!(
                    !names.contains(name),
                    "duplicate name {name} in category {}",
                    entry.category
                );
                names.push(name);
            }
        }
        let mut plugins: Vec<&str> = Vec::new();
        for name in PORTAL_WHITELIST.plugins {
            assert!(
                !name.is_empty() && !name.chars().any(char::is_control),
                "plugin names must be plain non-empty strings"
            );
            assert!(!plugins.contains(name), "duplicate plugin name {name}");
            plugins.push(name);
            assert!(
                !PORTAL_WHITELIST
                    .categories
                    .iter()
                    .any(|entry| entry.names.contains(name)),
                "plugin {name} must not also be listed in a category (rule 6)"
            );
        }
    }

    #[test]
    fn filter_and_repaginate_slices_and_rebuilds_meta() {
        // 被隐藏项使用虚构名（任何合理的名单编辑都不会收录它）；期望值全部
        // 经 `allows_entry` 计算，白名单任意改动（含 `enabled: false`）都不
        // 破坏本测试。
        let items = vec![
            item("rpi-websearch", "web"),
            item("not-listed-fixture", "web"),
            item("rpi-webfetch", "web"),
            item("not-listed-fixture", "integration"),
            item("rpi-todo", "workflow"),
        ];
        let shown: Vec<String> = items
            .iter()
            .filter(|item| allows_entry(&item.kind, &item.category, &item.name))
            .map(|item| item.name.clone())
            .collect();
        let page = filter_and_repaginate(items, 1, 2);
        assert_eq!(page.meta.total, shown.len() as u64);
        assert_eq!(page.meta.page, 1);
        assert_eq!(page.meta.per_page, 2);
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            shown.iter().take(2).map(String::as_str).collect::<Vec<_>>()
        );
        // 第二页取剩余项；超出范围的页返回空 items 但总数不变。
        let second_items = vec![
            item("rpi-websearch", "web"),
            item("rpi-webfetch", "web"),
            item("rpi-todo", "workflow"),
        ];
        let second_shown: Vec<String> = second_items
            .iter()
            .filter(|item| allows_entry(&item.kind, &item.category, &item.name))
            .map(|item| item.name.clone())
            .collect();
        let second = filter_and_repaginate(second_items, 2, 2);
        assert_eq!(
            second
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            second_shown
                .iter()
                .skip(2)
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
        let beyond = filter_and_repaginate(vec![item("rpi-todo", "workflow")], 9, 2);
        assert_eq!(beyond.items.len(), 0);
        assert_eq!(
            beyond.meta.total,
            u64::from(allows_entry("extension", "workflow", "rpi-todo"))
        );
    }

    #[test]
    fn filter_and_repaginate_keeps_portal_order() {
        // 过滤保持门户返回顺序（排序语义由门户负责，节点只剔除不重排）。
        // 期望顺序经 `allows_entry` 计算，白名单任意改动都不破坏本测试。
        let items = vec![
            item("rpi-todo", "workflow"),
            item("not-listed-fixture", "web"),
            item("rpi-websearch", "web"),
            item("rpi-goal", "workflow"),
        ];
        let expected: Vec<String> = items
            .iter()
            .filter(|item| allows_entry(&item.kind, &item.category, &item.name))
            .map(|item| item.name.clone())
            .collect();
        let page = filter_and_repaginate(items, 1, 10);
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
    }

    #[test]
    fn filter_and_repaginate_applies_plugin_dispatch() {
        // 插件条目（kind == "plugin"）走 plugins 名单：捆绑名单里的插件名
        // 放行，虚构插件名隐藏；期望值经 `allows_plugin` 计算，与名单内容脱钩。
        let mut plugin_item = item("not-listed-fixture", "workflow");
        plugin_item.kind = PLUGIN_KIND.into();
        let bundled = item(
            PORTAL_WHITELIST
                .plugins
                .first()
                .copied()
                .unwrap_or("rpi-todo"),
            "workflow",
        );
        let mut bundled_plugin = bundled;
        bundled_plugin.kind = PLUGIN_KIND.into();
        let items = vec![plugin_item, bundled_plugin];
        let expected: Vec<String> = items
            .iter()
            .filter(|item| allows_entry(&item.kind, &item.category, &item.name))
            .map(|item| item.name.clone())
            .collect();
        let page = filter_and_repaginate(items, 1, 10);
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert_eq!(page.meta.total, expected.len() as u64);
    }
}
