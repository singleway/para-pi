//! Fork 捆绑的资源门户白名单（portal whitelist）。
//!
//! 作用范围：「设置 → 集成 → 资源目录 → 发现资源」（Discover）的**显示**，
//! 以及通过门户的**新装**（`portal_install`，更新已装资源除外）。
//! 过滤在节点侧执行（`workspace/portal.rs`），桌面 / 手机 / CLI / Web
//! 所有客户端经节点查询时统一生效。
//!
//! # 修改白名单指南（只需编辑下方 `PORTAL_WHITELIST` 常量）
//!
//! - `enabled: true`  —— 严格白名单模式：**只有**下面列出的资源可见、可新装。
//! - `enabled: false` —— 关闭过滤，恢复上游行为（门户资源全部可见）。
//! - `categories` 里每个条目 = 一个类别：
//!   - `category`：门户目录中的类别字段原文（如 `"interface"`、`"workflow"`）。
//!   - `names`：该类别下允许的资源名列表。资源名 = 门户目录里的 `name`
//!     字段（全局唯一，跨类型不重名），照抄即可，例如 `"rpi-websearch"`。
//!
//! 规则（严格语义，改动前请通读）：
//!
//! 1. 名单里**没有**的类别 → 整个类别不显示。
//! 2. 类别列出了、但资源名不在 `names` 里 → 该资源不显示。
//! 3. `names: &[]`（空数组）→ 该类别**整类隐藏**（合法写法，用于临时下架某类）。
//! 4. 社区资源（门户里 `official: false`，如 `rpi-mesh`、`rpi-tavily`）默认被
//!    隐藏；想放行就把名字加进对应类别的 `names`。
//! 5. 把 `enabled` 改成 `false` 即完全关闭过滤；激活状态下把 `categories`
//!    清空会让「发现资源」一屏空白（合法但请确认是有意为之）。
//!
//! 豁免路径（不受白名单限制，属功能依赖而非“发现”）：
//!
//! - 已安装资源的**更新**（`PortalInstall.update` 非空）——名单变动不会卡死
//!   存量安装的升级。
//! - 全局↔项目间的**作用域复制**（`PortalInstall.copy`）——本地操作，不查门户。
//! - 「设置 → 模型」里安装 `rpi-provider` 的功能流程——走独立代码路径。
//!
//! 实用信息：
//!
//! - 修改后**重新编译发版**才生效（fork 捆绑默认，无运行时配置入口）。
//! - 名字拼错 = 该资源永远不显示（编译期只保证结构合法，不校验拼写）。
//!   可对照门户核实现有资源名：`GET {RPI_PORTAL_URL}/api/packages`
//!   （默认地址见 `config/downloads.json` 的 `RPI_PORTAL_URL`）。
//! - `whitelist.rs` 底部的单元测试会校验名单结构（类别/资源名非空、无重复、
//!   无控制字符），改坏结构时 `cargo test` 会直接报错。

use work_node_api::api::{PortalCatalog, PortalMeta, PortalPackage};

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
    /// 各类别名单。
    pub categories: &'static [WhitelistedCategory],
}

// ══════════════════════════════════════════════════════════════════════
// ▼▼▼ 修改白名单：只改下面这个常量（规则见文件顶部的「修改白名单指南」）▼▼▼
// ══════════════════════════════════════════════════════════════════════

/// Fork 捆绑的门户白名单。初始内容 = 门户当前全部官方资源
/// （`official: true`，共 46 项 / 11 类，按类别分组）；社区资源默认隐藏。
pub const PORTAL_WHITELIST: PortalWhitelist = PortalWhitelist {
    enabled: true,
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
            ],
        },
        WhitelistedCategory {
            category: "safety",
            names: &["rpi-permissions", "rpi-permission-gate"],
        },
        WhitelistedCategory {
            category: "web",
            names: &["rpi-websearch", "rpi-webfetch"],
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
                "job-scheduler",
                "rpi-agent-flow",
                "session-trace",
                "token-usage",
            ],
        },
    ],
};

// ══════════════════════════════════════════════════════════════════════
// ▲▲▲ 白名单常量到此为止；以下是策略逻辑，一般不需要修改 ▲▲▲
// ══════════════════════════════════════════════════════════════════════

/// 白名单是否激活（激活 = 严格过滤模式；关闭时一切透传）。
pub fn active() -> bool {
    PORTAL_WHITELIST.enabled
}

/// 单个资源是否允许显示 / 新装（读取捆绑常量）。
pub fn allows(category: &str, name: &str) -> bool {
    allows_in(&PORTAL_WHITELIST, category, name)
}

/// 纯函数核心：给定名单判断资源是否允许。未激活时放行一切；
/// 激活时严格匹配「类别 + 资源名」，未列出的类别/资源一律隐藏。
pub fn allows_in(whitelist: &PortalWhitelist, category: &str, name: &str) -> bool {
    if !whitelist.enabled {
        return true;
    }
    whitelist
        .categories
        .iter()
        .any(|entry| entry.category == category && entry.names.contains(&name))
}

/// 过滤并本地重新分页：门户是服务端分页，严格模式下必须先取回全量、
/// 过滤、再按客户端请求的 `page`/`per_page` 切片，`meta` 全部按过滤后
/// 口径重建，保证 UI 的页码与总数一致。`page`/`per_page` 的合法性由
/// 调用方（`catalog_query`）先行校验；越界页返回空 items。
pub fn filter_and_repaginate(items: Vec<PortalPackage>, page: u32, per_page: u32) -> PortalCatalog {
    let allowed: Vec<PortalPackage> = items
        .into_iter()
        .filter(|item| allows(&item.category, &item.name))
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
    }

    #[test]
    fn filter_and_repaginate_slices_and_rebuilds_meta() {
        let items = vec![
            item("rpi-websearch", "web"),
            item("rpi-tavily", "web"), // 社区资源：隐藏
            item("rpi-webfetch", "web"),
            item("rpi-mesh", "integration"), // 社区资源：隐藏
            item("rpi-todo", "workflow"),
        ];
        let page = filter_and_repaginate(items, 1, 2);
        assert_eq!(page.meta.total, 3);
        assert_eq!(page.meta.page, 1);
        assert_eq!(page.meta.per_page, 2);
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["rpi-websearch", "rpi-webfetch"]
        );
        // 第二页只剩一项；超出范围的页返回空 items 但总数不变。
        let second = filter_and_repaginate(
            vec![
                item("rpi-websearch", "web"),
                item("rpi-webfetch", "web"),
                item("rpi-todo", "workflow"),
            ],
            2,
            2,
        );
        assert_eq!(second.items.len(), 1);
        let beyond = filter_and_repaginate(vec![item("rpi-todo", "workflow")], 9, 2);
        assert_eq!(beyond.items.len(), 0);
        assert_eq!(beyond.meta.total, 1);
    }

    #[test]
    fn filter_and_repaginate_keeps_portal_order() {
        // 过滤保持门户返回顺序（排序语义由门户负责，节点只剔除不重排）。
        let items = vec![
            item("rpi-todo", "workflow"),
            item("rpi-tavily", "web"),
            item("rpi-websearch", "web"),
            item("rpi-goal", "workflow"),
        ];
        let page = filter_and_repaginate(items, 1, 10);
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["rpi-todo", "rpi-websearch", "rpi-goal"]
        );
    }
}
