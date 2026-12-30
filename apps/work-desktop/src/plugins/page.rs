//! Review a portable plugin before registering its UI and global resources.
#[path = "download.rs"]
mod download;
#[path = "extension_review.rs"]
mod extension_review;
#[path = "management.rs"]
mod management;

use std::{path::PathBuf, sync::Arc, time::Duration};

use download::{DownloadTarget, PluginDownload, download_preview};
use gpui::{
    ClipboardItem, Context, Div, FontWeight, PathPromptOptions, Pixels, Point, PromptButton,
    PromptLevel, Stateful, Task, Window, div, point, prelude::*, px,
};
use tokio::sync::watch;
use work_core::api::{newer_resource_version, portal_whitelist};
use work_host::plugins::{ExportError, Preferences, Record, catalog};
use work_plugin_api::{
    Archive, Contribution, Manifest, NativeKind, Source, UiSlot, canonical_plugin_id, kind_name,
};
use work_update::native::gpui::NetworkSettings;

use super::Shell;
use crate::{
    data::Node,
    icons::icon,
    shell::{
        InstallFeedback,
        desktop_plugins::{DevicePreferences, HOST_VERSION, Store},
    },
};

const MAX_PLUGIN_INSTALLATIONS: usize = 4;
static PLUGIN_WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn matches_plugin_query(query: &str, fields: &[&str]) -> bool {
    query.split_whitespace().all(|word| {
        fields
            .iter()
            .any(|field| field.to_lowercase().contains(word))
    })
}

/// Fork portal whitelist gate for plugin visibility and new installs.
/// Accepts the raw ID and its canonical form (the legacy `pi-rust.` prefix
/// normalization lives in `work_plugin_api::canonical_plugin_id`).
fn plugin_whitelist_allowed(id: &str) -> bool {
    portal_whitelist::allows_plugin(id) || portal_whitelist::allows_plugin(canonical_plugin_id(id))
}

/// Drop portal plugins outside the bundled plugin whitelist in place.
fn filter_plugin_portal(portal: &mut catalog::PortalPage) {
    // Fork whitelist: plugins absent from the bundled plugin list stay hidden
    // (same strict semantics as Discover).
    portal.retain(|plugin| plugin_whitelist_allowed(&plugin.name));
}

#[derive(Default)]
pub(super) struct Page {
    pub(super) installed: bool,
    expanded_plugin: Option<String>,
    portal_query: String,
    portal_page: u32,
    portal: Option<Result<catalog::PortalPage, String>>,
    portal_read: Option<Task<()>>,
    index: Option<Result<Arc<OfficialIndex>, String>>,
    index_read: Option<Task<()>>,
    development_status: Option<Result<(), String>>,
    pending: Option<Task<()>>,
    download: Option<PluginDownload>,
    preview: Option<Arc<Preview>>,
    list_offset: Point<Pixels>,
    details_open: bool,
    installations: Vec<Installation>,
    notice: Option<Result<Vec<String>, String>>,
}

fn same_plugin(plugin: &catalog::PortalPlugin, entry: &catalog::Entry) -> bool {
    canonical_plugin_id(&plugin.name) == canonical_plugin_id(&entry.id)
}

fn portal_download_key(plugin: &catalog::PortalPlugin) -> String {
    format!("portal:{}/{}", plugin.name, plugin.version)
}

struct Installation {
    preview: Arc<Preview>,
    stage: InstallationStage,
    task: Option<Task<()>>,
}

enum InstallationStage {
    Queued,
    Installing,
    Registering,
    Finished(Result<Vec<String>, String>),
}

impl InstallationStage {
    fn label(&self, shell: &Shell) -> &'static str {
        match self {
            Self::Queued => shell.tr("等待安装", "Waiting to install"),
            Self::Installing => shell.tr("正在安装插件资源", "Installing plugin resources"),
            Self::Registering => shell.tr("正在保存插件注册", "Registering the plugin"),
            Self::Finished(Ok(_)) => shell.tr("插件已安装", "Plugin installed"),
            Self::Finished(Err(_)) => shell.tr("安装失败", "Installation failed"),
        }
    }

    fn feedback(&self) -> InstallFeedback {
        match self {
            Self::Queued | Self::Installing | Self::Registering => InstallFeedback::Working,
            Self::Finished(Ok(_)) => InstallFeedback::Success,
            Self::Finished(Err(_)) => InstallFeedback::Failed,
        }
    }
}

impl Page {
    fn installation(&self, sha256: &str) -> Option<&Installation> {
        self.installations
            .iter()
            .rev()
            .find(|job| job.preview.archive.sha256() == sha256)
    }

    fn installing(&mut self, digest: Option<&str>) -> Option<&mut Installation> {
        let digest = digest?;
        self.installations
            .iter_mut()
            .find(|job| job.task.is_some() && job.preview.archive.sha256() == digest)
    }

    fn can_install(&self, archive: &Archive) -> bool {
        let id = canonical_plugin_id(&archive.manifest().id);
        self.pending.is_none()
            && self
                .installations
                .iter()
                .filter(|job| job.task.is_some())
                .count()
                < MAX_PLUGIN_INSTALLATIONS
            && !self.installations.iter().any(|job| {
                job.task.is_some() && canonical_plugin_id(&job.preview.archive.manifest().id) == id
            })
            && self
                .installation(archive.sha256())
                .is_none_or(|job| !matches!(job.stage, InstallationStage::Finished(Ok(_))))
    }
}

struct OfficialIndex {
    url: reqwest::Url,
    catalog: catalog::Catalog,
    // Positions belong to this immutable index only, never a prior release.
    compatible: std::collections::BTreeSet<usize>,
}

impl OfficialIndex {
    fn matching_release(&self, plugin: &catalog::PortalPlugin) -> Option<(usize, &catalog::Entry)> {
        if !plugin.has_official_release() {
            return None;
        }
        self.catalog
            .plugins
            .iter()
            .enumerate()
            .find(|(_, entry)| same_plugin(plugin, entry) && plugin.version == entry.version)
    }

    fn candidate(&self, record: &Record, entry: &catalog::Entry) -> bool {
        !record.development
            && record.source.as_deref().is_some_and(|source| {
                source == self.url.as_str() || catalog::is_official_source(source)
            })
            && (record.manifest.id == entry.id
                || canonical_plugin_id(&record.manifest.id) == entry.id)
            && newer_resource_version(&entry.version, &record.manifest.version)
    }

    fn update_for(&self, record: &Record) -> Option<(usize, &catalog::Entry)> {
        self.catalog
            .plugins
            .iter()
            .enumerate()
            .find(|(position, entry)| {
                self.compatible.contains(position) && self.candidate(record, entry)
            })
    }

    // Published v1 indexes carry no host or capability requirements. Check
    // the signed-off digest and parse the actual bundle with this build's
    // feature gates before offering a newer version. Never install in discovery.
    async fn check_updates<F, Fut>(
        &self,
        installed: &[Record],
        check: F,
    ) -> std::collections::BTreeSet<usize>
    where
        F: Fn(usize) -> Fut,
        Fut: Future<Output = bool>,
    {
        use futures_util::{StreamExt, stream};
        let positions = self
            .catalog
            .plugins
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                installed
                    .iter()
                    .any(|record| self.candidate(record, entry))
                    .then_some(i)
            });
        let mut checks = stream::iter(positions)
            .map(|i| {
                let future = check(i);
                async move { (i, future.await) }
            })
            .buffer_unordered(2);
        let mut compatible = std::collections::BTreeSet::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while let Ok(Some((i, ok))) = tokio::time::timeout_at(deadline, checks.next()).await {
            if ok {
                compatible.insert(i);
            }
        }
        compatible
    }

    async fn preview(
        &self,
        position: usize,
        network: &NetworkSettings,
    ) -> Result<Arc<Preview>, String> {
        let entry = self
            .catalog
            .plugins
            .get(position)
            .ok_or("Plugin entry is unavailable")?;
        let (archive, bytes) = self
            .catalog
            .desktop_archive(
                &catalog::http_with_network(network)?,
                &self.url,
                entry,
                HOST_VERSION,
                network,
            )
            .await?;
        Ok(Arc::new(Preview {
            archive,
            bytes,
            source: Some(self.url.to_string()),
        }))
    }
}

struct Preview {
    archive: Archive,
    bytes: Vec<u8>,
    source: Option<String>,
}

fn plugin_resource_client(
    preview: &Preview,
    unavailable: &str,
) -> Result<Option<work_client::WorkspaceClient>, String> {
    if preview.archive.manifest().needs_local_resources() {
        work_host::client()
            .map(Some)
            .ok_or_else(|| unavailable.to_owned())
    } else {
        Ok(None)
    }
}

fn save_plugin_archive(
    preview: &Preview,
    previous: Option<&Record>,
    client: Option<work_client::WorkspaceClient>,
    reinstall: bool,
    registering: impl FnOnce(),
) -> Result<(Store, Vec<work_plugin_api::PluginResourceResult>), String> {
    let grants = preview
        .archive
        .inspector_bundle()
        .into_iter()
        .flat_map(|bundle| bundle.actions().values())
        .map(|action| action.capability.clone())
        .chain(
            preview
                .archive
                .manifest()
                .background
                .iter()
                .flat_map(|bg| bg.permissions.iter().cloned()),
        )
        .collect();
    let pending = if reinstall {
        work_host::plugins::Store::reinstall_local_archive(&preview.archive, previous, grants)?
    } else {
        work_host::plugins::Store::install_with_inspector_grants(
            &preview.archive,
            preview.source.clone(),
            previous,
            grants,
        )?
    };
    let resources = match client {
        Some(client) => Node::install_plugin_resources(
            client,
            preview.bytes.clone(),
            HOST_VERSION,
            pending.extension_changes(HOST_VERSION),
        )?,
        None => Vec::new(),
    };
    registering();
    let store = pending.commit_with_archive(&preview.bytes).map_err(|error| {
        format!("Could not save the workbench registration: {error}. Import the same archive to retry.")
    })?;
    Ok((Store(store), resources))
}

impl Shell {
    fn publish_plugin_store(&mut self, store: Store, cx: &mut Context<Self>) {
        if store.revision >= self.desktop_plugins.archives.revision
            && cx
                .try_global::<Store>()
                .is_none_or(|current| current.revision <= store.revision)
        {
            self.desktop_plugins.set_archives(store.clone());
            cx.set_global(store);
        }
    }
    pub(crate) fn refresh_plugin_registrations(&mut self, cx: &mut Context<Self>) {
        self.read_plugin_registrations(false, cx);
    }

    pub(super) fn refresh_plugin_page(&mut self, cx: &mut Context<Self>) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        let page = &self.resource_settings.plugins;
        if page.installed {
            self.read_plugin_registrations(true, cx);
        } else {
            self.request_plugin_page(page.portal_page, cx);
        }
        self.read_official_plugins(cx);
    }

    pub(super) fn plugin_refresh_button(
        &self,
        label: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let page = &self.resource_settings.plugins;
        let enabled = page.pending.is_none() && (page.installed || page.portal_read.is_none());
        self.catalog_action_button("refresh-plugins", label, "refresh-cw", enabled)
            .when(enabled, |button| {
                button.on_click(cx.listener(|shell, _, _, cx| shell.refresh_plugin_page(cx)))
            })
    }

    pub(super) fn open_plugin_catalog(&mut self, cx: &mut Context<Self>) {
        let page = &self.resource_settings.plugins;
        let needs_index = page.index.is_none()
            && (!page.installed || !self.desktop_plugins.archives.records().is_empty());
        let query_changed = page.portal_query != self.resource_search.buffer.text.trim();
        if !page.installed
            && (query_changed || (page.portal.is_none() && page.portal_read.is_none()))
        {
            self.search_plugin_portal(cx);
        }
        if needs_index {
            self.read_official_plugins(cx);
        }
    }

    pub(super) fn search_plugin_portal(&mut self, cx: &mut Context<Self>) {
        if !self.resource_settings.plugins.installed && self.resource_search.buffer.is_committed() {
            self.read_plugin_portal(1, self.resource_search.buffer.text.trim().to_owned(), cx);
        }
    }

    fn request_plugin_page(&mut self, number: u32, cx: &mut Context<Self>) {
        if !self.resource_search.buffer.is_committed() {
            return;
        }
        let page = &self.resource_settings.plugins;
        let (number, text) = super::catalog_request(
            &page.portal_query,
            &self.resource_search.buffer.text,
            number,
        );
        self.read_plugin_portal(number, text, cx);
    }

    fn read_plugin_portal(&mut self, number: u32, query: String, cx: &mut Context<Self>) {
        let lang = self.tr("zh", "en");
        let network = self.download_network().clone();
        let background = cx.background_executor().clone();
        let page = &mut self.resource_settings.plugins;
        page.portal_page = number;
        page.portal_query.clone_from(&query);
        page.portal = None;
        page.portal_read = Some(cx.spawn(async move |this, cx| {
            let result = background
                .spawn(async move {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?;
                    runtime.block_on(async {
                        let client = catalog::http_with_network(&network)?;
                        catalog::desktop_portal_page(&client, &query, number, lang, &network).await
                    })
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.portal_read = None;
                page.portal = Some(result.map(|mut fetched| {
                    filter_plugin_portal(&mut fetched);
                    fetched
                }));
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn read_plugin_registrations(&mut self, manual: bool, cx: &mut Context<Self>) {
        let background = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let (archives, preferences, legacy) = background
                .spawn(async move {
                    (
                        work_host::plugins::Store::load(),
                        Preferences::load(),
                        manual.then(work_host::plugins::legacy_catalog),
                    )
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let error = archives
                    .as_ref()
                    .err()
                    .or_else(|| preferences.as_ref().err());
                if manual {
                    let page = &mut shell.resource_settings.plugins;
                    page.pending = None;
                    page.notice = error.map(|error| Err(error.clone()));
                }
                if let Ok(store) = archives
                    && (store.revision > shell.desktop_plugins.archives.revision
                        || (manual && store.revision == shell.desktop_plugins.archives.revision))
                    && cx
                        .try_global::<Store>()
                        .is_none_or(|current| current.revision <= store.revision)
                {
                    let store = Store(store);
                    shell.desktop_plugins.set_archives(store.clone());
                    cx.set_global(store);
                }
                if let Ok(preferences) = preferences
                    && preferences.revision() > shell.desktop_plugins.preferences.revision()
                    && cx
                        .try_global::<DevicePreferences>()
                        .is_none_or(|current| current.0.revision() < preferences.revision())
                {
                    cx.set_global(DevicePreferences(preferences));
                }
                if let Some(legacy) = legacy {
                    shell.desktop_plugins.set_legacy(legacy);
                }
                cx.notify();
            });
        });
        if manual {
            self.resource_settings.plugins.pending = Some(task);
            cx.notify();
        } else {
            task.detach();
        }
    }

    pub(super) fn select_plugin_source(&mut self, official: bool, cx: &mut Context<Self>) {
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() {
            return;
        }
        let installed = !official;
        if page.installed == installed {
            self.open_plugin_catalog(cx);
            return;
        }
        page.installed = installed;
        page.preview = None;
        page.notice = None;
        self.open_plugin_catalog(cx);
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn read_official_plugins(&mut self, cx: &mut Context<Self>) {
        let network = self.download_network().clone();
        let page = &mut self.resource_settings.plugins;
        if page.index_read.is_some() {
            return;
        }
        let installed = self.desktop_plugins.archives.records().to_vec();
        let background = cx.background_executor().clone();
        page.index_read = Some(cx.spawn(async move |this, cx| {
            let index = background
                .spawn(async move {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?;
                    runtime.block_on(async {
                        let client = catalog::http_with_network(&network)?;
                        let (url, catalog) =
                            catalog::desktop_index_with_network(&client, &network).await?;
                        let mut index = OfficialIndex {
                            url,
                            catalog,
                            compatible: Default::default(),
                        };
                        index.compatible = index
                            .check_updates(&installed, async |position| {
                                index.preview(position, &network).await.is_ok()
                            })
                            .await;
                        Ok(Arc::new(index))
                    })
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.index_read = None;
                page.index = Some(index);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn watch_plugin_development_archive(&self, cx: &mut Context<Self>) {
        let Some(path) = std::env::var_os("PARA_PI_PLUGIN_DEV_ARCHIVE").map(PathBuf::from) else {
            return;
        };
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut previous = None;
            loop {
                let path = path.clone();
                let last = previous;
                let update = background
                    .spawn(async move {
                        let stamp = std::fs::metadata(&path)
                            .and_then(|meta| Ok((meta.modified()?, meta.len())))
                            .ok();
                        if last == Some(stamp) {
                            return None;
                        }
                        Some((
                            stamp,
                            work_host::plugins::Store::reload_development_archive(
                                &path,
                                HOST_VERSION,
                            ),
                        ))
                    })
                    .await;
                if let Some((stamp, result)) = update {
                    previous = Some(stamp);
                    let observed = this.update(cx, |shell, cx| {
                        shell.resource_settings.plugins.development_status =
                            Some(result.map(|store| {
                                if cx
                                    .try_global::<Store>()
                                    .is_none_or(|current| current.revision < store.revision)
                                {
                                    cx.set_global(Store(store));
                                }
                            }));
                        cx.notify();
                    });
                    if observed.is_err() {
                        break;
                    }
                } else if this.upgrade().is_none() {
                    break;
                }
                background.timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    pub(super) fn installed_plugin_count(&self, query: &str) -> usize {
        let catalog = &self.desktop_plugins;
        catalog
            .archives
            .records()
            .iter()
            .filter(|record| Self::matches_installed_plugin(record, query))
            .count()
            + catalog
                .legacy()
                .iter()
                .filter(|plugin| matches_plugin_query(query, &[&plugin.name, &plugin.id]))
                .count()
    }

    fn matches_installed_plugin(record: &Record, query: &str) -> bool {
        let m = &record.manifest;
        matches_plugin_query(query, &[&m.name, &m.id, &m.version])
    }

    pub(super) fn plugin_update_all_button(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let page = &self.resource_settings.plugins;
        let query = self.resource_search.buffer.text.trim().to_lowercase();
        let count = page
            .index
            .as_ref()
            .and_then(|index| index.as_ref().ok())
            .map_or(0, |index| {
                self.desktop_plugins
                    .archives
                    .records()
                    .iter()
                    .filter(|record| {
                        Self::matches_installed_plugin(record, &query)
                            && index.update_for(record).is_some()
                    })
                    .count()
            });
        let enabled = count > 0
            && page.pending.is_none()
            && page.index_read.is_none()
            && !self.plugin_install_pending();
        Some(
            self.catalog_update_button(
                "update-all-plugins",
                page.download.as_ref().is_some_and(PluginDownload::batch),
                count,
                enabled,
            )?
            .when(enabled, |button| {
                button.on_click(
                    cx.listener(|shell, _, window, cx| shell.update_all_plugins(window, cx)),
                )
            }),
        )
    }

    fn update_all_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = &self.resource_settings.plugins;
        if page.pending.is_some() || page.index_read.is_some() || self.plugin_install_pending() {
            return;
        }
        let Some(Ok(index)) = page.index.clone() else {
            return;
        };
        let query = self.resource_search.buffer.text.trim().to_lowercase();
        let updates: Vec<_> = self
            .desktop_plugins
            .archives
            .records()
            .iter()
            .filter(|record| Self::matches_installed_plugin(record, &query))
            .filter_map(|record| {
                let (position, _) = index.update_for(record)?;
                Some((record.clone(), position))
            })
            .collect();
        if updates.is_empty() {
            return;
        }
        let detail = updates
            .iter()
            .map(|(record, position)| {
                format!(
                    "{}  v{} → v{}",
                    record.manifest.name,
                    record.manifest.version,
                    index.catalog.plugins[*position].version
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let warning = self.tr(
            "以下插件会复用兼容资源、自动安装缺失的官方依赖，也可能升级自己的全局扩展。原生扩展加载后拥有 rpi 进程的权限。",
            "These plugins reuse compatible resources, automatically install missing official dependencies and may upgrade their own global extensions. Native extensions run with the rpi process’s privileges when loaded.",
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            self.tr("信任并更新这些插件？", "Trust and update these plugins?"),
            Some(&format!("{warning}\n\n{detail}")),
            &[
                PromptButton::ok(self.tr("确认更新", "Update")),
                PromptButton::cancel(self.tr("取消", "Cancel")),
            ],
            cx,
        );
        let network = self.download_network().clone();
        let background = cx.background_executor().clone();
        let skipped = self.tr("已跳过面板授权", "Plugin permissions skipped");
        let no_local_node = self.tr(
            "请启动本机 rpi 节点以安装或核验全局资源。",
            "Start the local rpi node to install or verify global resources.",
        );
        let page = &mut self.resource_settings.plugins;
        page.notice = None;
        page.pending = Some(cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                let _ = this.update(cx, |shell, cx| {
                    shell.resource_settings.plugins.pending = None;
                    cx.notify();
                });
                return;
            }
            let total = updates.len();
            let (cancel, cancelled) = watch::channel(false);
            let mut failures = Vec::new();
            let mut updated = 0;
            for (finished, (previous, position)) in updates.into_iter().enumerate() {
                if *cancelled.borrow() {
                    break;
                }
                let release = format!(
                    "{} v{}",
                    previous.manifest.name, index.catalog.plugins[position].version
                );
                if this
                    .update(cx, |shell, cx| {
                        shell.resource_settings.plugins.download = Some(PluginDownload {
                            target: DownloadTarget::Batch {
                                finished,
                                total,
                                release: release.clone(),
                                writing: false,
                            },
                            cancel: cancel.clone(),
                        });
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                let download_index = index.clone();
                let download_network = network.clone();
                let stop = cancelled.clone();
                let downloaded = background
                    .spawn(async move {
                        download_preview(stop, download_index.preview(position, &download_network))
                    })
                    .await;
                // The user can cancel after network completion but before this UI turn.
                if *cancelled.borrow() {
                    break;
                }
                let result = async {
                    let Some(preview) = downloaded? else {
                        return Ok(None);
                    };
                    let panel = preview.archive.inspector_bundle();
                    let worker_spec = preview.archive.manifest().background.as_ref();
                    if worker_spec.is_some()
                        || panel.is_some_and(|bundle| !bundle.actions().is_empty())
                    {
                        let answer = cx
                            .update(|window, cx| {
                                this.update(cx, |shell, cx| {
                                    let permissions = panel
                                        .into_iter()
                                        .flat_map(|bundle| bundle.actions().iter())
                                        .map(|(action_id, action)| {
                                            let local = if action.local_only {
                                                shell.tr("（仅本机节点）", " (local node only)")
                                            } else {
                                                ""
                                            };
                                            format!("{action_id} → {}{local}", action.capability)
                                        })
                                        .chain(
                                            worker_spec
                                                .into_iter()
                                                .flat_map(|bg| &bg.permissions)
                                                .map(|permission| {
                                                    shell.plugin_permission_description(permission)
                                                }),
                                        )
                                        .chain(shell.plugin_limits(preview.archive.manifest()))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    let title = format!(
                                        "{} · {release}",
                                        shell.tr("授予插件权限？", "Grant plugin permissions?")
                                    );
                                    window.prompt(
                                        PromptLevel::Warning,
                                        &title,
                                        Some(&permissions),
                                        &[
                                            PromptButton::ok(
                                                shell.tr("授权并更新", "Grant and Update"),
                                            ),
                                            PromptButton::cancel(shell.tr("跳过", "Skip")),
                                        ],
                                        cx,
                                    )
                                })
                            })
                            .map_err(|error| error.to_string())?
                            .map_err(|error| error.to_string())?;
                        let granted = answer.await == Ok(0);
                        if *cancelled.borrow() {
                            return Ok(None);
                        }
                        if !granted {
                            return Err(skipped.to_owned());
                        }
                    }
                    let client = plugin_resource_client(&preview, no_local_node)?;
                    // Once a registry write starts, only later items can be stopped.
                    this.update(cx, |shell, cx| {
                        if let Some(PluginDownload {
                            target: DownloadTarget::Batch { writing, .. },
                            ..
                        }) = shell.resource_settings.plugins.download.as_mut()
                        {
                            *writing = true;
                            cx.notify();
                        }
                    })
                    .map_err(|error| error.to_string())?;
                    let stop = cancelled.clone();
                    background
                        .spawn(async move {
                            let _registry = PLUGIN_WRITES.lock().await;
                            if *stop.borrow() {
                                return Ok(None);
                            }
                            save_plugin_archive(&preview, Some(&previous), client, false, || {})
                                .map(|(store, _)| Some(store))
                        })
                        .await
                }
                .await;
                if this
                    .update(cx, |shell, cx| {
                        match result {
                            Ok(Some(store)) => {
                                updated += 1;
                                shell.publish_plugin_store(store, cx);
                            }
                            Ok(None) => (),
                            Err(error) => failures.push(format!("{release} · {error}")),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |shell, cx| {
                let label = if *cancelled.borrow() {
                    shell.tr("已取消批量更新，已更新", "Batch cancelled. Updated")
                } else {
                    shell.tr("更新成功", "Updated")
                };
                let message = format!("{label} · {updated}/{total}");
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                page.download = None;
                page.notice = Some(if failures.is_empty() {
                    Ok(vec![message])
                } else {
                    Err(format!("{message}\n{}", failures.join("\n")))
                });
                if shell.node.as_ref().is_some_and(Node::is_local) {
                    shell.resource_settings.pending = None;
                    shell.read_resource_catalog(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn plugin_page(&self, cx: &mut Context<Self>) -> Div {
        let page = &self.resource_settings.plugins;
        let busy = page.pending.is_some();
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .when(page.installed, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            self.catalog_text_action(
                                "import-plugin-tar",
                                self.tr("导入插件 TAR", "Import plugin TAR"),
                                !busy,
                            )
                            .on_click(cx.listener(|shell, _, _, cx| shell.pick_plugin(cx))),
                        )
                        .children(self.plugin_update_all_button(cx))
                        .when(busy && page.download.is_none(), |row| {
                            row.child(self.text(
                                self.tr("正在处理…", "Working…"),
                                13.0,
                                palette.muted,
                            ))
                        }),
                )
                .children(
                    page.installations
                        .iter()
                        .rev()
                        .filter(|job| {
                            job.preview.source.is_none()
                                && !matches!(job.stage, InstallationStage::Finished(Ok(_)))
                        })
                        .map(|job| {
                            let manifest = job.preview.archive.manifest();
                            let preview = job.preview.clone();
                            self.catalog_card(
                                &manifest.name,
                                &manifest.version,
                                None,
                                None,
                                Some(
                                    self.plugin_stage_button(
                                        job,
                                        cx.listener(move |shell, _, _, cx| {
                                            shell.show_plugin_preview(
                                                preview.clone(),
                                                shell.resource_settings.scroll.offset(),
                                                cx,
                                            );
                                        }),
                                    )
                                    .into_any_element(),
                                ),
                            )
                        }),
                )
            })
            .when_some(
                page.download.as_ref().filter(|job| job.batch()),
                |body, job| body.child(self.plugin_download_controls(job, cx)),
            )
            .when_some(page.notice.as_ref(), |body, notice| match notice {
                Ok(lines) => body.children(
                    lines
                        .iter()
                        .map(|line| self.text(line.clone(), 13.0, palette.muted)),
                ),
                Err(error) => body.child(self.text(error.clone(), 13.0, palette.danger)),
            })
            .when(!page.installed, |body| {
                body.child(self.official_plugin_list(cx))
            })
            .when(page.installed, |body| {
                body.child(self.installed_plugin_list(cx))
            })
    }

    fn installed_plugin_list(&self, cx: &mut Context<Self>) -> Div {
        let page = &self.resource_settings.plugins;
        let catalog = &self.desktop_plugins;
        let busy = page.pending.is_some();
        let palette = self.palette;
        let query = self.resource_search.buffer.text.trim().to_lowercase();
        let mut records = catalog
            .archives
            .records()
            .iter()
            .filter(|record| Self::matches_installed_plugin(record, &query))
            .collect::<Vec<_>>();
        // A jump from Plugin Management must land on the requested ID before partial matches.
        if !query.is_empty() {
            records.sort_by_key(|record| !record.manifest.id.eq_ignore_ascii_case(&query));
        }
        let mut legacy = catalog
            .legacy()
            .iter()
            .filter(|plugin| matches_plugin_query(&query, &[&plugin.name, &plugin.id]))
            .peekable();
        let empty = records.is_empty() && legacy.peek().is_none();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(page.development_status.as_ref().map(|status| match status {
                Ok(()) => self.text(
                    self.tr(
                        "开发归档热重载已开启。",
                        "Development archive reload is active.",
                    ),
                    13.0,
                    palette.muted,
                ),
                Err(error) => self.text(error.clone(), 13.0, palette.danger),
            }))
            .children(
                catalog
                    .problems()
                    .map(|error| self.text(error.clone(), 13.0, palette.danger)),
            )
            .children(
                self.plugin_preference_error()
                    .map(|error| self.text(error.to_owned(), 13.0, palette.danger)),
            )
            .when(empty, |body| {
                let message = if query.is_empty() {
                    self.tr("尚未安装插件。", "No plugins installed.")
                } else {
                    self.tr("没有匹配的已安装插件。", "No installed plugins match.")
                };
                body.child(self.text(message, 13.0, palette.muted))
            })
            .children(records.into_iter().map(|record| {
                let manifest = &record.manifest;
                let compatible = manifest.validate(HOST_VERSION).is_ok();
                let id = manifest.id.clone();
                let enabled = record.enabled;
                let label = if !compatible {
                    self.tr(
                        "与此工作台版本不兼容",
                        "Incompatible with this ParaPi version",
                    )
                } else if enabled {
                    self.tr("已启用", "Enabled")
                } else {
                    self.tr("已停用", "Disabled")
                };
                let update = page
                    .index
                    .as_ref()
                    .and_then(|index| index.as_ref().ok())
                    .and_then(|index| index.update_for(record));
                self.plugin_card(manifest, label)
                    .when_some(update, |card, (position, entry)| {
                        if let Some(job) = page
                            .download
                            .as_ref()
                            .filter(|job| job.matches(&entry.sha256))
                        {
                            return card.child(self.plugin_download_controls(job, cx));
                        }
                        if let Some(job) = page.installation(&entry.sha256) {
                            return card.child(div().flex().child(self.plugin_stage_button(
                                job,
                                cx.listener(move |shell, _, _, cx| {
                                    shell.preview_official_plugin(position, cx);
                                }),
                            )));
                        }
                        card.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.text(
                                    format!(
                                        "{} v{}",
                                        self.tr("可更新至", "Update available"),
                                        entry.version
                                    ),
                                    13.0,
                                    palette.info,
                                ))
                                .child(
                                    self.catalog_action_button(
                                        ("update-installed-plugin", position),
                                        self.tr("更新", "Update"),
                                        "arrow-up",
                                        !busy,
                                    )
                                    .when(!busy, |button| {
                                        button.on_click(cx.listener(move |shell, _, _, cx| {
                                            shell.preview_official_plugin(position, cx)
                                        }))
                                    }),
                                ),
                        )
                    })
                    .when(record.development, |card| {
                        card.child(self.text(
                            self.tr("开发归档", "Development archive"),
                            12.0,
                            palette.muted,
                        ))
                    })
                    .when(enabled && compatible, |card| {
                        let onboarding = manifest.onboarding.as_ref().filter(|_| {
                            !catalog.preferences.is_hidden(&manifest.id, "@onboarding")
                        });
                        card.when_some(onboarding, |card, onboarding| {
                            let id = manifest.id.clone();
                            let target = onboarding.settings.clone();
                            let dismiss_id = id.clone();
                            card.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_3()
                                    .bg(palette.subtle)
                                    .child(self.text(onboarding.text.clone(), 13.0, palette.text))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                self.catalog_action_button(
                                                    gpui::SharedString::from(format!(
                                                        "setup-plugin-{id}"
                                                    )),
                                                    self.tr("配置插件", "Configure Plugin"),
                                                    "settings",
                                                    !busy,
                                                )
                                                .on_click(cx.listener(
                                                    move |shell, _, window, cx| {
                                                        if let Some(surface) = shell
                                                            .resolve_plugin_target(
                                                                id.clone(),
                                                                target.clone(),
                                                                UiSlot::SettingsSections,
                                                            )
                                                        {
                                                            shell.open_plugin_settings(
                                                                surface, window, cx,
                                                            );
                                                        }
                                                    },
                                                )),
                                            )
                                            .child(
                                                self.catalog_action_button(
                                                    gpui::SharedString::from(format!(
                                                        "dismiss-plugin-{dismiss_id}"
                                                    )),
                                                    self.tr("关闭引导", "Dismiss Setup"),
                                                    "x",
                                                    !busy,
                                                )
                                                .on_click(cx.listener(move |shell, _, _, cx| {
                                                    let id = dismiss_id.clone();
                                                    shell.save_plugin_preference(
                                                        move || {
                                                            Preferences::set_hidden(
                                                                &id,
                                                                "@onboarding",
                                                                true,
                                                            )
                                                        },
                                                        cx,
                                                    );
                                                })),
                                            ),
                                    ),
                            )
                        })
                    })
                    .when(enabled && compatible, |card| {
                        let entries = self.plugin_entry_settings(manifest, cx);
                        card.when(!entries.is_empty(), |card| {
                            card.child(
                                self.plugin_review_section(
                                    self.tr("工作台入口", "Workbench entries"),
                                )
                                .children(entries),
                            )
                        })
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                self.catalog_text_action(
                                    gpui::SharedString::from(format!("plugin-toggle-{id}")),
                                    if enabled {
                                        self.tr("停用插件", "Disable plugin")
                                    } else {
                                        self.tr("启用插件", "Enable plugin")
                                    },
                                    !busy && (enabled || compatible),
                                )
                                .on_click(cx.listener(
                                    move |shell, _, _, cx| {
                                        shell.set_plugin_enabled(id.clone(), !enabled, cx)
                                    },
                                )),
                            )
                            .when(
                                enabled
                                    && compatible
                                    && record
                                        .inspector_grants
                                        .iter()
                                        .any(|grant| grant.starts_with("background.host.")),
                                |row| {
                                    let plugin = manifest.id.clone();
                                    let running = self.project_worker_active(&plugin);
                                    let label = if running {
                                        self.tr("停止项目后台", "Stop project worker")
                                    } else {
                                        self.tr("启动项目后台", "Start project worker")
                                    };
                                    let enabled = !busy
                                        && (running
                                            || (self.project.is_some()
                                                && self.node.as_ref().is_some_and(Node::is_local)));
                                    row.child(
                                        self.catalog_text_action(
                                            gpui::SharedString::from(format!("worker-{plugin}")),
                                            label,
                                            enabled,
                                        )
                                        .when(
                                            enabled,
                                            |button| {
                                                button.on_click(cx.listener(
                                                    move |shell, _, window, cx| {
                                                        shell.toggle_project_worker(
                                                            &plugin, running, window, cx,
                                                        );
                                                    },
                                                ))
                                            },
                                        ),
                                    )
                                },
                            )
                            .when(
                                enabled
                                    && compatible
                                    && !record.data_predecessors.is_empty()
                                    && self.project.is_some()
                                    && self.node.as_ref().is_some_and(Node::is_local),
                                |row| {
                                    let record = record.clone();
                                    row.child(
                                        self.catalog_text_action(
                                            gpui::SharedString::from(format!(
                                                "import-state-{}",
                                                record.manifest.id
                                            )),
                                            self.tr(
                                                "导入旧版项目数据",
                                                "Import previous project data",
                                            ),
                                            !busy,
                                        )
                                        .when(
                                            !busy,
                                            |button| {
                                                button.on_click(cx.listener(
                                                    move |shell, _, window, cx| {
                                                        shell
                                                            .import_plugin_data(&record, window, cx)
                                                    },
                                                ))
                                            },
                                        ),
                                    )
                                },
                            )
                            .when(!record.inspector_grants.is_empty(), |row| {
                                row.child(self.plugin_permissions_button(record, !busy, cx))
                            })
                            .child({
                                let record = record.clone();
                                self.catalog_text_action(
                                    gpui::SharedString::from(format!(
                                        "plugin-export-{}",
                                        manifest.id
                                    )),
                                    self.tr("导出插件归档", "Export plugin archive"),
                                    !busy,
                                )
                                .on_click(cx.listener(
                                    move |shell, _, _, cx| shell.export_plugin(record.clone(), cx),
                                ))
                            })
                            .child(self.plugin_remove_button(record, cx)),
                    )
            }))
            .children(legacy.map(|plugin| {
                div()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.line)
                    .child(self.text(plugin.name.clone(), 14.0, palette.text))
                    .child(self.text(
                        format!(
                            "{} · {}",
                            plugin.id,
                            self.tr("本机旧版清单", "Local legacy manifest")
                        ),
                        12.0,
                        palette.muted,
                    ))
            }))
    }

    fn official_plugin_list(&self, cx: &mut Context<Self>) -> Div {
        let page = &self.resource_settings.plugins;
        let palette = self.palette;
        let body = div().flex().flex_col().gap_3();
        let index = page
            .index
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map(Arc::as_ref);
        let portal = page.portal.as_ref().and_then(|result| result.as_ref().ok());
        let query = page.portal_query.to_lowercase();
        let fallback = page.portal.as_ref().is_some_and(Result::is_err);
        body.when(page.portal_read.is_some(), |body| {
            body.child(self.install_feedback(
                "official-plugins-loading",
                self.tr("正在读取官方插件…", "Loading official plugins…"),
                InstallFeedback::Working,
            ))
        })
        .when_some(
            page.portal
                .as_ref()
                .and_then(|result| result.as_ref().err()),
            |body, error| body.child(self.text(error.clone(), 13.0, palette.danger)),
        )
        .when(
            page.index.as_ref().is_some_and(Result::is_err)
                || index.is_some_and(|index| index.catalog.desktop_partial),
            |body| {
                body.child(self.text(
                    self.tr(
                        "部分发布索引暂时无法读取。",
                        "Some release indexes are unavailable.",
                    ),
                    13.0,
                    palette.muted,
                ))
            },
        )
        .when(portal.is_some_and(|p| p.items.is_empty()), |body| {
            let message = if query.is_empty() {
                self.tr("暂无官方插件。", "No official plugins available.")
            } else {
                self.tr("没有匹配的官方插件。", "No official plugins match.")
            };
            body.child(self.text(message, 13.0, palette.muted))
        })
        .children(
            portal
                .into_iter()
                .flat_map(|page| &page.items)
                .enumerate()
                .map(|(position, plugin)| self.portal_plugin_card(position, plugin, index, cx)),
        )
        .when(fallback, |body| {
            body.children(
                index
                    .into_iter()
                    .flat_map(|index| index.catalog.plugins.iter().enumerate())
                    // Fork whitelist: the index fallback list follows the
                    // same plugin-list gate as the portal list.
                    .filter(|(_, entry)| {
                        plugin_whitelist_allowed(&entry.id)
                            && matches_plugin_query(&query, &[&entry.id, &entry.version])
                    })
                    .map(|(position, entry)| self.indexed_plugin_card(position, entry, cx)),
            )
        })
        .when_some(portal, |body, portal| {
            let number = portal.page();
            let pages = portal.pages();
            body.when(number > 1 || pages > 1, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(number > 1, |bar| {
                            bar.child(self.plugin_portal_page_button(
                                "plugin-portal-prev",
                                self.tr("上一页", "Previous"),
                                "chevron-left",
                                number - 1,
                                cx,
                            ))
                        })
                        .child(self.text(format!("{number} / {pages}"), 13.0, palette.muted))
                        .when((number as usize) < pages && number < u32::MAX, |bar| {
                            bar.child(self.plugin_portal_page_button(
                                "plugin-portal-next",
                                self.tr("下一页", "Next"),
                                "chevron-right",
                                number + 1,
                                cx,
                            ))
                        }),
                )
            })
        })
    }

    fn indexed_plugin_card(
        &self,
        position: usize,
        entry: &catalog::Entry,
        cx: &mut Context<Self>,
    ) -> Div {
        let installed = self.installed_catalog_plugin(&entry.id);
        let download = self
            .resource_settings
            .plugins
            .download
            .as_ref()
            .filter(|job| job.matches(&entry.sha256));
        let action = self.indexed_plugin_action(position, entry, installed, download.is_some(), cx);
        let actions = self.plugin_card_actions(action, installed, None, cx);
        self.catalog_card(
            &entry.id,
            &entry.version,
            None,
            installed.map(|record| record.manifest.version.as_str()),
            Some(actions.into_any_element()),
        )
        .debug_selector(|| format!("plugin-index-card-{position}"))
        .child(self.compatibility_badges(&[]))
        .when_some(download, |card, job| {
            card.child(self.plugin_download_controls(job, cx))
        })
    }

    fn indexed_plugin_action(
        &self,
        position: usize,
        entry: &catalog::Entry,
        installed: Option<&Record>,
        downloading: bool,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let page = &self.resource_settings.plugins;
        let exact = installed.is_some_and(|record| record.sha256 == entry.sha256);
        let update = installed
            .is_some_and(|record| newer_resource_version(&entry.version, &record.manifest.version));
        let checked = page
            .index
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .is_some_and(|index| index.compatible.contains(&position));
        let operation = page.installation(&entry.sha256);
        let progress = operation
            .filter(|job| !exact || job.task.is_some())
            .map(|job| {
                self.plugin_stage_button(
                    job,
                    cx.listener(move |shell, _, _, cx| {
                        shell.preview_official_plugin(position, cx);
                    }),
                )
            });
        let action = (!exact && operation.is_none() && !downloading).then(|| {
            let can_open = page.pending.is_none();
            let label = if update && !checked {
                self.tr("检查兼容性", "Check compatibility")
            } else if update {
                self.tr("更新", "Update")
            } else {
                self.tr("安装", "Install")
            };
            self.catalog_action_button(
                ("preview-official-plugin", position),
                label,
                if update && checked {
                    "arrow-up"
                } else {
                    "download"
                },
                can_open,
            )
            .when(can_open, |button| {
                button.on_click(cx.listener(move |shell, _, _, cx| {
                    shell.preview_official_plugin(position, cx);
                }))
            })
        });
        progress.or(action)
    }

    fn plugin_portal_page_button(
        &self,
        id: &'static str,
        label: &'static str,
        direction: &'static str,
        page: u32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.catalog_action_button(id, label, direction, true)
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell
                    .resource_settings
                    .scroll
                    .set_offset(point(px(0.0), px(0.0)));
                shell.request_plugin_page(page, cx);
            }))
    }

    fn portal_plugin_card(
        &self,
        position: usize,
        entry: &catalog::PortalPlugin,
        index: Option<&OfficialIndex>,
        cx: &mut Context<Self>,
    ) -> Div {
        let page = &self.resource_settings.plugins;
        let portal_download = page
            .download
            .as_ref()
            .filter(|job| job.matches(&portal_download_key(entry)));
        let indexed = index
            .filter(|_| portal_download.is_none())
            .and_then(|index| index.matching_release(entry));
        let installed = self.installed_catalog_plugin(&entry.name);
        let (action, download) = if let Some((position, release)) = indexed {
            let download = page
                .download
                .as_ref()
                .filter(|job| job.matches(&release.sha256));
            let action =
                self.indexed_plugin_action(position, release, installed, download.is_some(), cx);
            (action, download)
        } else {
            let update = installed.is_some_and(|record| {
                newer_resource_version(&entry.version, &record.manifest.version)
            });
            let action = (entry.has_official_release()
                && portal_download.is_none()
                && (installed.is_none() || update))
                .then(|| {
                    let entry = entry.clone();
                    let id =
                        gpui::SharedString::from(format!("plugin-verify-release/{}", entry.name));
                    let label = if update {
                        self.tr("检查兼容性", "Check compatibility")
                    } else {
                        self.tr("安装", "Install")
                    };
                    let can_open = page.pending.is_none();
                    self.catalog_action_button(id, label, "download", can_open)
                        .when(can_open, |button| {
                            button.on_click(cx.listener(move |shell, _, _, cx| {
                                shell.preview_portal_plugin(entry.clone(), cx);
                            }))
                        })
                });
            (action, portal_download)
        };
        let actions = self.plugin_card_actions(action, installed, Some(entry), cx);
        self.catalog_card(
            self.portal_plugin_title(entry),
            &entry.version,
            None,
            installed.map(|r| r.manifest.version.as_str()),
            Some(actions.into_any_element()),
        )
        .debug_selector(|| format!("plugin-portal-card-{position}"))
        .child(self.compatibility_badges(&entry.tags))
        .when_some(entry.description(self.tr("zh", "en")), |card, text| {
            card.child(self.text(text.to_owned(), 12.0, self.palette.muted))
        })
        .when_some(download, |card, job| {
            card.child(self.plugin_download_controls(job, cx))
        })
    }

    fn installed_catalog_plugin(&self, id: &str) -> Option<&Record> {
        let id = canonical_plugin_id(id);
        self.desktop_plugins
            .archives
            .records()
            .iter()
            .find(|record| canonical_plugin_id(&record.manifest.id) == id)
    }

    fn plugin_card_actions(
        &self,
        action: Option<Stateful<Div>>,
        installed: Option<&Record>,
        portal: Option<&catalog::PortalPlugin>,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .children(action)
            .children(installed.map(|record| self.plugin_remove_button(record, cx)))
            .children(portal.and_then(|entry| self.plugin_website_button(entry)))
    }

    fn portal_plugin_title<'a>(&self, entry: &'a catalog::PortalPlugin) -> &'a str {
        let title = if self.tr("zh", "en") == "zh" {
            &entry.name_zh
        } else {
            &entry.name_en
        };
        if title.is_empty() { &entry.name } else { title }
    }

    fn plugin_website_button(&self, entry: &catalog::PortalPlugin) -> Option<Stateful<Div>> {
        let url = entry.page.clone()?;
        Some(
            self.catalog_action_button(
                gpui::SharedString::from(format!("official-plugin-page/{}", entry.name)),
                self.tr("查看官网", "View on Website"),
                "arrow-up-right",
                true,
            )
            .on_click(move |_, _, cx| cx.open_url(url.as_str())),
        )
    }

    pub(in crate::shell) fn import_plugin_data(
        &self,
        record: &Record,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
            .filter(|p| !p.removed)
        else {
            return;
        };
        let Some(node) = self.node.clone().filter(Node::is_local) else {
            return;
        };
        let root = project.path.clone();
        let project = project.id.clone();
        let revision = self.desktop_plugins.archives.revision;
        let navigation = self.navigation_revision;
        let record = record.clone();
        let versions = record
            .data_predecessors
            .iter()
            .map(|(v, d)| format!("{v} · {d}"))
            .collect::<Vec<_>>()
            .join("\n");
        let explanation=self.tr("从下列最近一个有数据的版本复制状态、兼容配置、检查点及任务。可能包含敏感内容。不会覆盖新数据、转移授权和密钥或自动执行任务。","Copy state, compatible settings, checkpoints and jobs from the newest listed version with data. Data may be sensitive. No overwrite, grant transfer, credential transfer or automatic execution.");
        let detail = format!(
            "{} · {}\n{root}\n{explanation}\n{versions}",
            record.manifest.id, record.manifest.version
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            self.tr("确认导入旧版项目数据？", "Import previous project data?"),
            Some(&detail),
            &[
                PromptButton::ok(self.tr("导入", "Import")),
                PromptButton::cancel(self.tr("取消", "Cancel")),
            ],
            cx,
        );
        cx.spawn(async move |shell, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let valid = shell.update(cx, |shell, _| {
                shell.navigation_revision == navigation
                    && shell
                        .node
                        .as_ref()
                        .is_some_and(|n| n.same_connection(&node))
                    && shell
                        .project
                        .and_then(|index| shell.snapshot.projects.get(index))
                        .is_some_and(|p| p.id == project && p.path == root && !p.removed)
            });
            if !matches!(valid, Ok(true)) {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::data::plugin_sessions::persistent::import_previous(
                        &record, revision, &project, &root,
                    )
                })
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.navigation_revision == navigation {
                    shell.show_workbench_notice(
                        result.unwrap_or_else(|error| error),
                        Duration::from_secs(6),
                        cx,
                    );
                }
            });
        })
        .detach();
    }
    fn plugin_permissions_button(
        &self,
        record: &Record,
        can_revoke: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let record = record.clone();
        self.catalog_text_action(
            gpui::SharedString::from(format!("plugin-permissions-{}", record.manifest.id)),
            self.tr("查看插件权限", "View plugin permissions"),
            true,
        )
        .on_click(cx.listener(move |shell, _, window, cx| {
            let title = format!(
                "{} · {}",
                record.manifest.name,
                shell.tr("插件权限", "Plugin permissions"),
            );
            let grants = record
                .inspector_grants
                .iter()
                .map(|grant| format!("• {}", shell.plugin_permission_description(grant)))
                .chain(shell.plugin_limits(&record.manifest))
                .collect::<Vec<_>>()
                .join("\n");
            let detail = format!(
                "{}\n\n{grants}",
                shell.tr(
                    "后台权限在面板关闭后仍有效。",
                    "Background permissions remain active after closing the panel."
                ),
            );
            let mut buttons = vec![PromptButton::cancel(shell.tr("关闭", "Close"))];
            if can_revoke {
                buttons.push(PromptButton::new(
                    shell.tr("撤销全部插件权限", "Revoke all plugin permissions"),
                ));
            }
            let answer = window.prompt(PromptLevel::Info, &title, Some(&detail), &buttons, cx);
            let record = record.clone();
            cx.spawn(async move |this, cx| {
                if answer.await == Ok(1) {
                    let _ =
                        this.update(cx, |shell, cx| shell.revoke_plugin_panel_grants(record, cx));
                }
            })
            .detach();
        }))
    }

    fn plugin_limits(&self, manifest: &work_plugin_api::Manifest) -> Vec<String> {
        let Some(limits) = &manifest.limits else {
            return vec![];
        };
        let models = limits.models.as_ref().map(|items| {
            items
                .iter()
                .map(|m| format!("{} / {}", m.provider, m.id))
                .collect()
        });
        [
            (
                self.tr("直接读取路径", "Direct read paths"),
                &limits.read_roots,
            ),
            (
                self.tr("直接保存路径", "Direct save paths"),
                &limits.write_roots,
            ),
            (self.tr("HTTPS 域名", "HTTPS domains"), &limits.domains),
            (
                self.tr("直接调用工具", "Direct tool calls"),
                &limits.direct_tools,
            ),
            (
                self.tr("允许选择的模型", "Allowed model selections"),
                &models,
            ),
            (
                self.tr("项目测试命令", "Project test commands"),
                &limits.commands,
            ),
        ]
        .into_iter()
        .filter_map(|(title, items)| {
            items.as_ref().map(|items| {
                format!(
                    "{title} · {}",
                    if items.is_empty() {
                        self.tr("全部拒绝", "None").to_string()
                    } else {
                        items.join(", ")
                    }
                )
            })
        })
        .collect()
    }

    fn plugin_permission_description(&self, grant: &str) -> String {
        if let Some(name) = grant.strip_prefix("background.host.") {
            return format!(
                "{} · {}",
                self.tr("关闭面板后仍可调用", "Available after closing the panel"),
                self.plugin_permission_description(&format!("desktop.{name}"))
            );
        }
        let (zh, en) = match grant {
            "background.run" => (
                "允许桌面启动后台脚本，关闭面板后仍可运行",
                "Run a worker in the desktop app even after the panel closes",
            ),
            "background.hooks.observe" => (
                "让后台脚本观察本插件的会话、模型和工具操作",
                "Let the worker observe this plugin’s session, model and tool operations",
            ),
            "background.hooks.transform" => (
                "变换本插件的请求参数和返回文本，执行前核对最终请求",
                "Transform this plugin’s inputs and output text with final request review",
            ),
            "background.hooks.intercept" => (
                "拦截本插件发起的执行请求",
                "Veto this plugin’s own execution requests",
            ),
            "background.tools.provide" => (
                "向本机智能体公布工具，逐次确认后执行并返回结果",
                "Expose tools to local agents and run them after individual confirmation",
            ),
            "background.services.call" => (
                "发现和调用获准的后台服务",
                "Discover and call permitted background services",
            ),
            "background.services.provide" => (
                "向获准的插件提供后台服务",
                "Provide services to permitted plugins",
            ),
            "background.events.enqueue" => (
                "将数据持久投递给获准的插件，接收方离线时仍会保存",
                "Queue persistent events for approved plugins, including offline receivers",
            ),
            "background.events.receive" => (
                "接收并确认授权插件的持久事件",
                "Read and acknowledge persistent events from approved plugins",
            ),
            "background.events.publish" => (
                "向获准的插件发布事件",
                "Publish events to permitted plugins",
            ),
            "background.events.subscribe" => (
                "接收获准插件的事件",
                "Receive events from permitted plugins",
            ),
            name if name.starts_with("background.connect.") => (
                "允许与指定插件交换数据",
                "Allow data exchange with the named plugin",
            ),
            "desktop.runtime.bindProject" => (
                "确认后在当前项目启动独立后台脚本",
                "Start an independent project worker after confirmation",
            ),
            "desktop.runtime.unbindProject" => (
                "停止本插件的项目后台脚本",
                "Stop this plugin’s project worker",
            ),
            "desktop.runtime.projectStatus" => (
                "查看项目后台脚本状态和日志",
                "Read project worker status and logs",
            ),
            "desktop.runtime.start" => ("启动此插件的后台脚本", "Start this plugin's worker"),
            "desktop.runtime.stop" => ("停止此插件的后台脚本", "Stop this plugin's worker"),
            "desktop.runtime.reload" => ("重启此插件的后台脚本", "Reload this plugin's worker"),
            "desktop.runtime.metrics" => (
                "查看本插件的后台耗时与失败统计",
                "View worker timings and failure counts",
            ),
            "desktop.runtime.status" => {
                ("查看此插件的后台状态", "View this plugin's worker status")
            }
            "desktop.runtime.logs" => ("读取此插件的后台日志", "Read this plugin's worker logs"),
            "desktop.runtime.message" => (
                "与此插件的后台脚本交换数据",
                "Exchange data with this plugin's worker",
            ),
            "desktop.usageNodes" => (
                "查看哪些节点提供用量统计",
                "List nodes that provide usage statistics",
            ),
            "desktop.queryUsage" => ("读取节点的用量汇总", "Read a node's usage totals"),
            "desktop.queryUsageEntries" => (
                "读取节点的逐条用量记录，包括模型、Token 数及已记录费用",
                "Read individual usage records, including models, token counts, and recorded costs",
            ),
            "desktop.readToolDefinitionUsage" => (
                "查看本机当前会话的启用工具数量与定义用量估算",
                "Read active tool count and estimated definition size for the current local session",
            ),
            "desktop.readExtensionHistory" => (
                "读取和订阅依赖扩展发布的本机跨会话统计记录",
                "Read and subscribe to local cross-session statistics published by extension dependencies",
            ),
            "desktop.setExtensionCollection" => (
                "更改本机依赖扩展的历史记录与上下文采集开关",
                "Change local extension history and context collection preferences",
            ),
            "desktop.readExtensionSnapshot" => (
                "读取本机当前会话中依赖扩展公开的统计快照",
                "Read snapshots published by extension dependencies for the current local session",
            ),
            "desktop.storage.get" => (
                "读取此插件保存在本机的数据",
                "Read this plugin's locally stored data",
            ),
            "desktop.storage.set" => (
                "在本机保存或更新此插件的数据",
                "Save or update this plugin's local data",
            ),
            "desktop.storage.delete" => (
                "删除此插件保存在本机的数据",
                "Delete this plugin's locally stored data",
            ),
            "desktop.browser.observe" => (
                "查看工作台浏览器标签页及状态",
                "View workbench browser tabs and their state",
            ),
            "desktop.browser.read" => (
                "读取工作台浏览器中的网页内容",
                "Read web pages in the workbench browser",
            ),
            "desktop.browser.interact" => (
                "操作工作台浏览器中的网页控件",
                "Interact with page controls in the workbench browser",
            ),
            "desktop.browser.navigate" => (
                "控制工作台浏览器打开和切换页面",
                "Navigate pages in the workbench browser",
            ),
            "desktop.browser.capture" => (
                "截取工作台浏览器中的网页画面",
                "Capture web pages in the workbench browser",
            ),
            "desktop.browser.upload" => (
                "通过工作台浏览器上传文件",
                "Upload files through the workbench browser",
            ),
            "desktop.browser.download" => (
                "通过工作台浏览器下载文件",
                "Download files through the workbench browser",
            ),
            "desktop.files.list" => ("列出项目文件", "List project files"),
            "desktop.files.read" => ("读取项目文件", "Read project files"),
            "desktop.files.search" => ("搜索项目文件", "Search project files"),
            "desktop.files.save" => ("保存项目文件", "Save project files"),
            "desktop.git.status" => ("查看项目的 Git 状态", "View project Git status"),
            "desktop.git.diff" => ("查看项目的 Git 差异", "View project Git diffs"),
            "desktop.git.history" => ("查看项目的 Git 历史", "View project Git history"),
            "desktop.tasks.run" => ("运行项目任务", "Run project tasks"),
            "desktop.tasks.status" => ("查看项目任务状态", "View project task status"),
            "desktop.network.get" => ("发送网络读取请求", "Make network read requests"),
            "desktop.agent.run" => ("在项目中运行 Agent", "Run an agent in the project"),
            "desktop.insertDraft" => ("向会话输入框填入草稿", "Insert a conversation draft"),
            "desktop.notify" => ("显示桌面通知", "Show desktop notifications"),
            "desktop.observeTools" => ("查看会话工具调用状态", "View conversation tool activity"),
            work_plugin_api::TAKE_SLASH_COMMAND => (
                "接收你主动执行的本插件斜杠命令和参数，不读取其他草稿",
                "Receive this plugin’s submitted slash commands and arguments, without reading other drafts",
            ),
            "desktop.setComposerCompletions" => {
                ("设置输入框的补全建议", "Set composer suggestions")
            }
            "desktop.readSessionTrace" => ("读取会话运行追踪", "Read session traces"),
            "desktop.readLangfuseTrace" => ("读取 Langfuse 追踪", "Read Langfuse traces"),
            "desktop.setProjectEntries" => (
                "设置项目菜单中的插件入口",
                "Set plugin entries in project menus",
            ),
            "desktop.capabilities.get" => (
                "查看本面板获准的动作及会话支持情况",
                "Inspect this panel’s approved actions and session support",
            ),
            "desktop.tools.list" => (
                "列出已声明的可用工具和参数结构",
                "List declared session tools and schemas",
            ),
            "desktop.tools.call" => (
                "经确认执行与动作 ID 同名的工具并读取结果",
                "Run the tool named by the action ID with confirmation and read its result",
            ),
            "desktop.tools.status" => (
                "查询本面板的工具调用状态和结果",
                "Read this panel’s tool call status and results",
            ),
            "desktop.tools.cancel" => {
                ("取消本面板发起的工具调用", "Cancel this panel’s tool calls")
            }
            "desktop.models.list" => ("查看支持直接生成的模型", "List models for text generation"),
            "desktop.models.stream" => (
                "确认后发起有预算的模型请求",
                "Start a budgeted model request with confirmation",
            ),
            "desktop.models.read" => (
                "读取本面板的生成文本和用量",
                "Read this panel’s generated text and usage",
            ),
            "desktop.models.cancel" => ("取消本面板的生成请求", "Cancel this panel’s generation"),
            "desktop.secrets.request" => (
                "确认后从所选文件导入指定端点的令牌",
                "Import a token for a specific endpoint from the selected file after confirmation",
            ),
            "desktop.secrets.use" => (
                "确认后使用令牌请求指定 HTTPS 端点，只返回状态码",
                "Send an approved authenticated HTTPS request and return only the status code",
            ),
            "desktop.secrets.revoke" => (
                "确认后删除本插件指定端点的令牌",
                "Delete this plugin’s endpoint token after confirmation",
            ),
            "desktop.config.schema" => (
                "读取本插件的配置定义",
                "Read this plugin’s configuration schema",
            ),
            "desktop.config.get" => ("读取本插件的项目配置", "Read project plugin settings"),
            "desktop.config.set" => (
                "确认后修改项目配置",
                "Change project plugin settings with confirmation",
            ),
            "desktop.config.reset" => (
                "确认后恢复默认配置",
                "Reset project plugin settings with confirmation",
            ),
            "desktop.state.get" => ("读取本项目的插件状态", "Read plugin state for this project"),
            "desktop.state.set" => ("写入本项目的插件状态", "Save plugin state for this project"),
            "desktop.state.transaction" => {
                ("批量更新或删除插件状态", "Atomically change plugin state")
            }
            "desktop.checkpoints.save" => ("保存本项目的插件检查点", "Save project checkpoints"),
            "desktop.checkpoints.restore" => ("读取本项目的插件检查点", "Read project checkpoints"),
            "desktop.jobs.retry" => (
                "确认后从头重新执行任务",
                "Retry a job from the beginning with confirmation",
            ),
            "desktop.jobs.pause" => ("暂停脚本任务", "Pause worker jobs"),
            "desktop.jobs.progress" => ("读取任务进度", "Read job progress"),
            "desktop.jobs.archive" => ("归档非运行任务", "Archive stopped jobs"),
            "desktop.jobs.delete" => ("清理指定任务详情", "Remove job details"),
            "desktop.jobs.prune" => (
                "批量清理已完成或归档的任务详情",
                "Prune completed or archived jobs",
            ),
            "desktop.jobs.subscribe" => ("订阅任务进度", "Subscribe to job progress"),
            "desktop.jobs.create" => (
                "确认后启动持久任务",
                "Start a persistent job after confirmation",
            ),
            "desktop.jobs.list" => ("列出本项目的插件任务", "List this plugin’s project jobs"),
            "desktop.jobs.get" => (
                "读取本插件的任务输入、结果和检查点",
                "Read job inputs, results and checkpoints",
            ),
            "desktop.jobs.cancel" => (
                "确认后取消本插件的持久任务",
                "Cancel a persistent job after confirmation",
            ),
            "desktop.jobs.resume" => (
                "确认后从检查点继续或重跑任务",
                "Resume a worker or rerun a command after confirmation",
            ),
            "desktop.workspaces.create" => (
                "确认后创建 Git 工作树",
                "Create a Git worktree with confirmation",
            ),
            "desktop.workspaces.list" => (
                "查看插件在本项目创建的工作树",
                "List this plugin’s project worktrees",
            ),
            "desktop.workspaces.inspect" => ("读取工作树状态", "Read worktree status"),
            "desktop.workspaces.diff" => (
                "确认后读取工作树差异",
                "Read worktree changes with confirmation",
            ),
            "desktop.workspaces.apply" => (
                "确认后应用工作树差异",
                "Apply worktree changes with confirmation",
            ),
            "desktop.workspaces.merge" => (
                "确认后快进合并工作树提交",
                "Fast-forward to a worktree commit with confirmation",
            ),
            "desktop.workspaces.remove" => (
                "确认后移除干净的工作树",
                "Remove a clean worktree with confirmation",
            ),
            "desktop.workspaces.session" => (
                "确认后注册工作树项目并创建受限会话",
                "Register a worktree project and create a restricted session with confirmation",
            ),
            "desktop.sessions.list" => (
                "查看当前项目的会话目录",
                "List sessions in the current project",
            ),
            "desktop.sessions.get" => ("读取关联会话的元数据", "Read bound session metadata"),
            "desktop.sessions.attach" => (
                "确认后关联目录中的会话",
                "Attach a listed session with confirmation",
            ),
            "desktop.sessions.resume" => (
                "确认后恢复归档或中断的会话",
                "Restore an archived session or resume pending work with confirmation",
            ),
            "desktop.sessions.fork" => ("确认后创建会话分支", "Fork a session with confirmation"),
            "desktop.sessions.history" => (
                "确认后读取历史消息正文",
                "Read user and assistant text with confirmation",
            ),
            "desktop.sessions.configure" => (
                "确认后更改会话模型",
                "Change the bound model with confirmation",
            ),
            "desktop.sessions.archive" => ("确认后归档会话", "Archive a session with confirmation"),
            "desktop.sessions.acquire" => (
                "确认后取得限时的插件独占执行权",
                "Request exclusive plugin control for a limited time",
            ),
            "desktop.sessions.releaseControl" => (
                "释放本面板的会话控制权",
                "Release this panel’s session control",
            ),
            "desktop.sessions.create" => {
                ("创建受限的项目会话", "Create restricted project sessions")
            }
            "desktop.sessions.open" => ("关联用户选中的会话", "Bind the selected session"),
            "desktop.sessions.release" => (
                "释放本面板的会话句柄及订阅",
                "Release this panel’s session handles and subscriptions",
            ),
            "desktop.sessions.observe" => ("读取已关联会话的状态", "Read bound session status"),
            "desktop.resources.list" => (
                "查看已核验的资源目录、摘要和会话选择",
                "List verified resources, digests and current selection",
            ),
            "desktop.resources.resolve" => (
                "核对本机插件资源依赖版本",
                "Resolve installed resource dependencies",
            ),
            "desktop.resources.apply" => (
                "确认后替换空闲会话的资源，原生扩展可执行代码",
                "Switch idle session resources after confirmation. Native extensions can execute code",
            ),
            "desktop.sessions.resources" => (
                "读取已关联会话的资源名称",
                "Read bound session resource names",
            ),
            "desktop.sessions.send" => (
                "确认后向已关联会话发送消息",
                "Send messages to bound sessions with confirmation",
            ),
            "desktop.sessions.steer" => (
                "确认后引导指定运行",
                "Steer the specified run with confirmation",
            ),
            "desktop.sessions.followUp" => (
                "确认后向指定运行追加跟进消息",
                "Queue a follow-up for the specified run with confirmation",
            ),
            "desktop.sessions.stop" => (
                "确认后停止已关联会话的运行",
                "Stop bound runs with confirmation",
            ),
            "desktop.events.subscribe" => (
                "订阅已关联会话的运行事件",
                "Subscribe to bound session lifecycle events",
            ),
            "desktop.events.assistant" => (
                "确认后读取会话助手正文流",
                "Read assistant text deltas with confirmation",
            ),
            "desktop.events.compaction" => {
                ("观察上下文压缩进度", "Observe context compaction progress")
            }
            "desktop.events.files" => (
                "监听本机项目内的可见文件路径变化",
                "Watch visible files in a local project directory",
            ),
            "desktop.events.git" => (
                "观察本机项目 Git 状态和分支变化",
                "Watch local Git status and branch changes",
            ),
            "desktop.events.turns" => (
                "订阅回合边界和排队数量",
                "Observe turn boundaries and queue counts",
            ),
            "desktop.events.tools" => (
                "订阅工具名称和执行状态",
                "Observe tool names and execution status",
            ),
            "desktop.events.unsubscribe" => (
                "取消本面板的事件订阅",
                "End this panel's event subscriptions",
            ),
            "desktop.openProjectSession" => ("打开项目会话", "Open project conversations"),
            work_core::components::jobs::LIST_PROJECTS => (
                "查看本机已注册项目的名称和目录",
                "Read registered local project names and paths",
            ),
            "desktop.listProjectModels" => ("查看项目可用的模型", "List available project models"),
            "desktop.observeContext" => (
                "查看当前会话的上下文用量、窗口大小与压缩阈值",
                "View current session context usage, window size and compaction threshold",
            ),
            "desktop.observeSession" => ("查看当前会话状态", "View current session state"),
            "desktop.observeWorkspace" => ("查看当前工作区状态", "View current workspace state"),
            "desktop.observeChat" => ("查看当前会话消息", "View current conversation messages"),
            "desktop.observeInput" => ("查看会话输入框状态", "View composer state"),
            "desktop.observeTheme" => ("查看工作台主题", "View the workbench theme"),
            "desktop.startAgentFlow" => ("启动 Agent Flow", "Start an Agent Flow"),
            "desktop.controlAgentFlow" => ("控制 Agent Flow", "Control an Agent Flow"),
            "desktop.observeAgentFlow" => ("查看 Agent Flow 状态", "View Agent Flow state"),
            "desktop.openAgentFlowWorker" => (
                "打开 Agent Flow 子会话",
                "Open an Agent Flow worker conversation",
            ),
            _ => {
                return format!(
                    "{}（{grant}）",
                    self.tr("调用自定义能力", "Call a custom capability")
                );
            }
        };
        self.tr(zh, en).to_owned()
    }

    fn plugin_entry_location(&self, slot: UiSlot) -> &'static str {
        let (zh, en) = match slot {
            UiSlot::CenterTabs => ("中央工作区", "Center tabs"),
            UiSlot::EditorTabs => ("编辑器页签", "Editor tabs"),
            UiSlot::BottomPanels => ("底部面板", "Bottom panels"),
            UiSlot::CommandPalette => ("命令面板", "Command palette"),
            UiSlot::CommandShortcuts => ("快捷键", "Shortcuts"),
            UiSlot::ContextMenu => ("消息上下文菜单", "Message context menu"),
            UiSlot::MessageRenderer => ("消息卡片", "Message renderer"),
            UiSlot::ToolRenderer => ("工具卡片", "Tool renderer"),
            UiSlot::InputActivity => ("输入区活动", "Input activity"),
            UiSlot::HeaderActions => ("会话标题操作", "Conversation header"),
            UiSlot::ConversationStatus => ("会话状态栏", "Conversation status"),
            UiSlot::StatusItems => ("工作台状态栏", "Workbench status"),
            UiSlot::NotificationProvider => ("通知操作", "Notification actions"),
            UiSlot::HomeCards => ("工作台首页", "Workbench home"),
            UiSlot::ProjectCreateActions => ("新建项目菜单", "New project menu"),
            UiSlot::ProjectTreeActions => ("项目文件树工具栏", "Project file tree toolbar"),
            UiSlot::ProjectRowMenu => ("侧栏项目菜单", "Sidebar project menu"),
            UiSlot::SidebarEntries => ("侧栏", "Sidebar"),
            UiSlot::SidebarRailActions => ("左侧图标栏", "Left icon bar"),
            UiSlot::SidebarFooterActions => ("侧栏底部", "Sidebar footer"),
            UiSlot::ConversationMessageActions => ("会话消息菜单", "Conversation message menu"),
            UiSlot::ConversationTurnAfter => ("会话回复下方", "Below conversation replies"),
            UiSlot::ConversationToolResult => ("工具结果区域", "Tool result area"),
            UiSlot::InspectorTabs => ("右侧面板标签栏", "Right panel tab bar"),
            UiSlot::SidebarTabs => ("左侧插件栏", "Left plugin panel"),
            UiSlot::BrowserMenu => ("浏览器菜单", "Browser menu"),
            UiSlot::BrowserToolbar => ("浏览器工具栏", "Browser toolbar"),
            UiSlot::ComposerActions => ("会话输入区操作栏", "Composer action bar"),
            UiSlot::ComposerCommands => ("输入框斜杠命令", "Composer slash commands"),
            UiSlot::ComposerCompletions => ("输入框补全列表", "Composer suggestions"),
            UiSlot::ComposerFooterItems => ("会话输入区底部", "Composer footer"),
            UiSlot::SettingsMenuItems => ("设置菜单", "Settings menu"),
            UiSlot::SettingsSections => ("设置页面", "Settings page"),
            UiSlot::NestedComponents => ("插件面板内", "Inside the plugin panel"),
            UiSlot::SessionRowMenu => ("侧栏会话菜单", "Sidebar conversation menu"),
            UiSlot::SessionTitleView => ("会话标题区域", "Conversation title area"),
            UiSlot::InspectorMenu => ("右侧面板菜单", "Right panel menu"),
            UiSlot::ComposerControls => ("会话输入区控件栏", "Composer controls"),
            UiSlot::MarkdownCodeBlock => ("会话代码块", "Conversation code blocks"),
            UiSlot::MarkdownCodeAfter => ("会话代码块下方", "Below conversation code blocks"),
        };
        self.tr(zh, en)
    }

    fn plugin_remove_button(&self, record: &Record, cx: &mut Context<Self>) -> Stateful<Div> {
        let enabled =
            self.resource_settings.plugins.pending.is_none() && !self.plugin_install_pending();
        let record = record.clone();
        self.catalog_text_action(
            gpui::SharedString::from(format!("remove-catalog-plugin/{}", record.manifest.id)),
            self.tr("卸载插件", "Uninstall plugin"),
            enabled,
        )
        .when(enabled, |button| {
            button.on_click(cx.listener(move |shell, _, window, cx| {
                shell.confirm_plugin_uninstall(record.clone(), window, cx);
            }))
        })
    }

    fn preview_official_plugin(&mut self, position: usize, cx: &mut Context<Self>) {
        let page = &self.resource_settings.plugins;
        let Some(Ok(index)) = &page.index else { return };
        let Some(entry) = index.catalog.plugins.get(position) else {
            return;
        };
        let offset = self.resource_settings.scroll.offset();
        if let Some(operation) = page.installation(&entry.sha256) {
            let preview = operation.preview.clone();
            self.show_plugin_preview(preview, offset, cx);
            return;
        }
        let index = index.clone();
        self.download_plugin_preview(
            entry.sha256.clone(),
            move |network| async move { index.preview(position, &network).await },
            cx,
        );
    }

    fn preview_portal_plugin(&mut self, entry: catalog::PortalPlugin, cx: &mut Context<Self>) {
        self.download_plugin_preview(
            portal_download_key(&entry),
            move |network| async move {
                let client = catalog::http_with_network(&network)?;
                let (url, archive, bytes) =
                    catalog::desktop_portal_archive(&client, &entry, HOST_VERSION, &network)
                        .await?;
                Ok(Arc::new(Preview {
                    archive,
                    bytes,
                    source: Some(url.to_string()),
                }))
            },
            cx,
        );
    }

    fn download_plugin_preview<F, Download>(
        &mut self,
        key: String,
        preview: Download,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<Arc<Preview>, String>>,
        Download: FnOnce(NetworkSettings) -> F + Send + 'static,
    {
        let network = self.download_network().clone();
        let offset = self.resource_settings.scroll.offset();
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() {
            return;
        }
        let (job, cancelled) = PluginDownload::start(DownloadTarget::Single(key));
        page.download = Some(job);
        page.preview = None;
        page.notice = None;
        let background = cx.background_executor().clone();
        page.pending = Some(cx.spawn(async move |this, cx| {
            let result =
                background
                    .spawn(async move {
                        download_preview(cancelled, async move { preview(network).await })
                    })
                    .await;
            let _ = this.update(cx, |shell, cx| {
                let cancelled = shell.tr("已取消下载", "Download cancelled");
                let page = &mut shell.resource_settings.plugins;
                match page.finish_download(result) {
                    Ok(Some(preview)) => shell.show_plugin_preview(preview, offset, cx),
                    Ok(None) => page.notice = Some(Ok(vec![cancelled.to_owned()])),
                    Err(error) => page.notice = Some(Err(error)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn plugin_entry_settings(&self, manifest: &Manifest, cx: &Context<Self>) -> Vec<Div> {
        let palette = self.palette;
        manifest
            .contributions
            .iter()
            .filter_map(|item| match item {
                Contribution::Ui {
                    id,
                    title,
                    slot,
                    order,
                    ..
                } => {
                    let location = self.plugin_entry_location(*slot);
                    Some(self.plugin_contribution_controls(
                        &manifest.id,
                        id,
                        title,
                        location,
                        *order,
                        cx,
                    ))
                }
                Contribution::SettingsPanel { title, fields, .. } => Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .bg(palette.subtle)
                        .rounded(px(6.0))
                        .child(self.text(title.clone(), 14., palette.text))
                        .children(fields.iter().map(|field| {
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(self.text(field.label.clone(), 12., palette.muted))
                                .child(self.text(field.text.clone(), 13., palette.text))
                        })),
                ),
                Contribution::PromptTemplate { .. } => None,
            })
            .collect()
    }

    fn plugin_contribution_controls(
        &self,
        plugin: &str,
        contribution: &str,
        title: &str,
        location: &str,
        default_order: i32,
        cx: &Context<Self>,
    ) -> Div {
        let prefs = &self.desktop_plugins.preferences;
        let hidden = prefs.is_hidden(plugin, contribution);
        let order = prefs.order(plugin, contribution).unwrap_or(default_order);
        let visibility_id =
            gpui::SharedString::from(format!("plugin-visibility/{plugin}/{contribution}"));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(self.text(title.to_owned(), 13.0, self.palette.text))
                    .child(self.text(location.to_owned(), 12.0, self.palette.muted)),
            )
            .child(
                self.catalog_text_action(
                    visibility_id,
                    if hidden {
                        self.tr("显示入口", "Show entry")
                    } else {
                        self.tr("隐藏入口", "Hide entry")
                    },
                    true,
                )
                .on_click(cx.listener({
                    let (plugin, contribution) = (plugin.to_owned(), contribution.to_owned());
                    move |shell, _, _, cx| {
                        let (plugin, contribution) = (plugin.clone(), contribution.clone());
                        shell.save_plugin_preference(
                            move || Preferences::set_hidden(&plugin, &contribution, !hidden),
                            cx,
                        );
                    }
                })),
            )
            .children([-1_i32, 1_i32].into_iter().map(|delta| {
                let (plugin, contribution) = (plugin.to_owned(), contribution.to_owned());
                let id = gpui::SharedString::from(format!(
                    "plugin-order/{plugin}/{contribution}/{delta}"
                ));
                let title = if delta < 0 {
                    self.tr("提前一档", "Move earlier")
                } else {
                    self.tr("延后一档", "Move later")
                };
                let help = format!(
                    "{} {order} · {}",
                    self.tr("当前顺序值", "Current order"),
                    self.tr(
                        "同一位置的入口按数值从小到大排列",
                        "Entries in the same location are ordered from lowest to highest"
                    ),
                );
                self.navigation_tooltip(self.catalog_text_action(id, title, true), help)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        let (plugin, contribution) = (plugin.clone(), contribution.clone());
                        shell.save_plugin_preference(
                            move || {
                                Preferences::set_order(
                                    &plugin,
                                    &contribution,
                                    Some(order.saturating_add(delta)),
                                )
                            },
                            cx,
                        );
                    }))
            }))
    }

    fn plugin_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        enabled: bool,
    ) -> Stateful<Div> {
        self.button(id, label)
            .when(enabled, |button| button.tab_index(0))
            .when(!enabled, |button| button.opacity(0.55))
    }

    fn plugin_host_requirement(&self, manifest: &Manifest) -> String {
        let current = self.tr("当前版本", "Current");
        format!(
            "ParaPi {} · {current} {HOST_VERSION}",
            manifest.engines.work
        )
    }

    fn plugin_card(&self, manifest: &Manifest, status: &str) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.line)
            .child(
                self.text(manifest.name.clone(), 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(
                format!("v{} · {status}", manifest.version),
                12.0,
                palette.muted,
            ))
            .child(self.text(self.plugin_host_requirement(manifest), 12.0, palette.muted))
            .children(manifest.resources.iter().map(|resource| {
                let origin = match &resource.source {
                    Source::Global { .. } => self.tr("复用全局", "Reuse global"),
                    _ => self.tr("安装到本机全局", "Install globally on this device"),
                };
                self.text(
                    format!(
                        "{} {} {} · {origin}",
                        kind_name(resource.kind),
                        resource.name,
                        resource.version
                    ),
                    13.0,
                    palette.muted,
                )
            }))
            .children(manifest.dependencies.iter().map(|dependency| {
                let required = self.tr("依赖", "Requires");
                let kind = kind_name(dependency.kind);
                let label = format!(
                    "{required} {kind} {} · {}",
                    dependency.name, dependency.version
                );
                let label = match &dependency.sha256 {
                    Some(digest) => format!("{label} · SHA-256 {digest}"),
                    None => label,
                };
                self.text(label, 13.0, palette.muted)
            }))
            .children(manifest.contributions.iter().filter_map(|item| {
                let Contribution::PromptTemplate { command, label, .. } = item else {
                    return None;
                };
                Some(self.text(format!("/{command} · {label}"), 13.0, palette.muted))
            }))
    }

    pub(in crate::shell) fn plugin_install_pending(&self) -> bool {
        let page = &self.resource_settings.plugins;
        page.download.as_ref().is_some_and(PluginDownload::batch)
            || page.installations.iter().any(|job| job.task.is_some())
    }

    pub(in crate::shell) fn plugin_review_open(&self) -> bool {
        self.resource_tab == Some(super::ResourceTab::Plugins)
            && !self.resource_settings.downloads
            && self.resource_settings.plugins.preview.is_some()
    }

    fn show_plugin_preview(
        &mut self,
        preview: Arc<Preview>,
        offset: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        // A previous successful job does not prove the plugin is still installed.
        let registered = self
            .registered_plugin(preview.archive.manifest())
            .is_some_and(|record| record.sha256 == preview.archive.sha256());
        let page = &mut self.resource_settings.plugins;
        if !registered {
            page.installations.retain(|job| {
                job.preview.archive.sha256() != preview.archive.sha256()
                    || !matches!(job.stage, InstallationStage::Finished(Ok(_)))
            });
        }
        page.preview = Some(preview);
        page.details_open = false;
        page.list_offset = offset;
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    pub(super) fn dismiss_plugin_preview(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.plugin_review_open() {
            return false;
        }
        let page = &mut self.resource_settings.plugins;
        page.preview = None;
        self.resource_settings.scroll.set_offset(page.list_offset);
        cx.notify();
        true
    }

    fn plugin_stage_button(
        &self,
        job: &Installation,
        click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    ) -> Stateful<Div> {
        let icon = match job.stage.feedback() {
            InstallFeedback::Success => "check",
            InstallFeedback::Failed => "circle-alert",
            _ => "chevron-right",
        };
        self.catalog_action_button(
            gpui::SharedString::from(format!("plugin-stage-{}", job.preview.archive.sha256())),
            job.stage.label(self),
            icon,
            true,
        )
        .on_click(click)
    }

    pub(super) fn plugin_task_count(&self) -> usize {
        let page = &self.resource_settings.plugins;
        usize::from(page.download.is_some())
            + page
                .installations
                .iter()
                .filter(|job| job.task.is_some())
                .count()
    }

    pub(super) fn plugin_tasks(&self, cx: &mut Context<Self>) -> Option<Div> {
        let page = &self.resource_settings.plugins;
        let preview = page.preview.as_ref().filter(|preview| {
            preview.source.is_some() && page.installation(preview.archive.sha256()).is_none()
        });
        if self.plugin_task_count() == 0 && preview.is_none() {
            return None;
        }
        let mut body = div().flex().flex_col().gap_2();
        if let Some(job) = &page.download {
            body = body
                .child(self.plugin_download_controls(job, cx))
                .child(self.pending_download_bar("plugin-download-progress"));
        }
        if let Some(preview) = preview {
            let label = self.tr("检查插件权限", "Review permissions");
            body = body.child(
                self.button("review-plugin-download", label)
                    .child(self.text(
                        preview.archive.manifest().name.clone(),
                        13.,
                        self.palette.text,
                    ))
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.resource_tab = Some(super::ResourceTab::Plugins);
                        shell.resource_settings.downloads = false;
                        shell.resource_settings.updates_only = false;
                        shell.focus_settings_title(window);
                        cx.notify();
                    })),
            );
        }
        Some(
            body.children(
                page.installations
                    .iter()
                    .rev()
                    .filter(|job| job.task.is_some())
                    .map(|job| {
                        let preview = job.preview.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.text(
                                preview.archive.manifest().name.clone(),
                                13.,
                                self.palette.text,
                            ))
                            .child(self.plugin_stage_button(
                                job,
                                cx.listener(move |shell, _, _, cx| {
                                    shell.resource_tab = Some(super::ResourceTab::Plugins);
                                    shell.resource_settings.downloads = false;
                                    shell.resource_settings.updates_only = false;
                                    shell.show_plugin_preview(
                                        preview.clone(),
                                        shell.resource_settings.scroll.offset(),
                                        cx,
                                    );
                                }),
                            ))
                    }),
            ),
        )
    }

    pub(in crate::shell) fn plugin_review(&self, cx: &mut Context<Self>) -> (Div, Div) {
        let page = &self.resource_settings.plugins;
        let preview = page.preview.as_ref().expect("open plugin review");
        let archive = &preview.archive;
        let manifest = archive.manifest();
        let palette = self.palette;
        let stage = page.installation(archive.sha256()).map(|job| &job.stage);
        let installed = matches!(stage, Some(InstallationStage::Finished(Ok(_))));
        let working = stage.is_some_and(|stage| stage.feedback() == InstallFeedback::Working);
        let available = !manifest.needs_local_resources() || work_host::client().is_some();
        let can_install = page.can_install(archive) && available;
        let native_code = manifest
            .resources
            .iter()
            .any(|resource| resource.kind == NativeKind::Extension)
            || manifest
                .dependencies
                .iter()
                .any(|dependency| dependency.kind == NativeKind::Extension);
        let registered = self.registered_plugin(manifest);
        let prior =
            registered.filter(|r| newer_resource_version(&manifest.version, &r.manifest.version));
        let reinstall = extension_review::requires_confirmation(preview, registered, stage);
        let version = prior.filter(|_| !installed).map_or_else(
            || format!("v{}", manifest.version),
            |record| format!("v{} → v{}", record.manifest.version, manifest.version),
        );
        let panel = archive.inspector_bundle();
        let rpidive_provider_labels: Vec<_> = panel
            .map(|panel| {
                panel
                    .rpidive_providers()
                    .iter()
                    .map(|provider| format!("{} · {}", provider.name, provider.id))
                    .collect()
            })
            .unwrap_or_default();
        let grants =
            manifest.background.is_some() || panel.is_some_and(|panel| !panel.actions().is_empty());
        let confirm = match (prior.is_some(), grants) {
            _ if reinstall => self.tr("核对并重装", "Review Reinstall"),
            (true, true) => self.tr("信任、授权并更新", "Trust, Grant and Update"),
            (true, false) => self.tr("信任并更新", "Trust and Update"),
            (false, true) => self.tr("信任、授权并安装", "Trust, Grant and Install"),
            (false, false) => self.tr("信任并安装", "Trust and Install"),
        };
        let back = if installed {
            self.tr("完成", "Done")
        } else if working || stage.is_some() || !page.installed {
            self.tr("返回列表", "Back to list")
        } else {
            self.tr("取消", "Cancel")
        };
        let metadata = format!("{version} · {}", self.tr("此电脑", "This computer"));
        let header = div()
            .flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(42.0))
                    .rounded(px(9.0))
                    .bg(palette.subtle)
                    .child(icon("blocks", 21.0, palette.info)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .child(
                        self.text(manifest.name.clone(), 23.0, palette.text)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(self.text(metadata, 13.0, palette.muted)),
            );
        let resources = manifest.resources.iter().map(|resource| {
            let action = match resource.source {
                Source::Global { .. } => self.tr("复用全局", "Reuse global"),
                Source::Prebuilt { .. } if reinstall => {
                    self.tr("核对后重装", "Review and reinstall")
                }
                Source::Prebuilt { .. } => {
                    self.tr("安装或升级全局扩展", "Install or upgrade globally")
                }
                _ => self.tr("安装到全局", "Install globally"),
            };
            let label = format!(
                "{} {} · {}",
                kind_name(resource.kind),
                resource.name,
                resource.version
            );
            self.plugin_review_row(label, action)
        });
        let dependencies = manifest.external_dependencies().map(|resource| {
            let label = format!(
                "{} {} · {}",
                kind_name(resource.kind),
                resource.name,
                resource.version
            );
            let label = match &resource.bundle {
                Some(bundle) => format!("{label} · {bundle}"),
                None => label,
            };
            let action = if resource.kind == NativeKind::Skill && resource.bundle.is_none() {
                self.tr("核验本机全局技能", "Verify installed global skill")
            } else {
                self.tr(
                    "复用或自动安装官方依赖",
                    "Reuse or install official dependency",
                )
            };
            self.plugin_review_row(label, action)
        });
        let panel_permissions = panel.map(|panel| {
            if panel.actions().is_empty() {
                return self.text(self.tr("只读面板", "Read-only panel"), 13.0, palette.muted);
            }
            let explanation = self.tr(
                "面板打开时可调用下列能力。节点能力使用面板当前的连接权限。",
                "The open panel can use these capabilities with its current node connection permissions.",
            );
            div().flex().flex_col().gap_2()
                .child(self.text(explanation, 13.0, palette.muted))
                .children(panel.actions().iter().map(|(id, action)| {
                    let label = format!("{id} → {}", action.capability);
                    let scope = if action.local_only { self.tr("仅本机节点", "Local node only") } else { "" };
                    self.plugin_review_row(label, scope)
                }))
        });
        let entries = manifest.contributions.iter().map(|contribution| {
            let label = match contribution {
                Contribution::PromptTemplate { command, label, .. } => {
                    format!("/{command} · {label}")
                }
                Contribution::SettingsPanel { title, .. } | Contribution::Ui { title, .. } => {
                    title.clone()
                }
            };
            self.text(label, 13.0, palette.text)
        });
        let error = match stage {
            Some(InstallationStage::Finished(Err(error))) => Some(error),
            _ => None,
        };
        let body = div()
            .flex().flex_col().gap_4().min_w_0()
            .child(header)
            .child(self.text(self.plugin_host_requirement(manifest), 13.0, palette.muted))
            .when_some(error, |body, error| body.child(self.text(self.plugin_install_error(error), 13.0, palette.danger)))
            .when(!available && !installed && !working, |body| {
                let message = self.tr(
                    "启动本机 rpi 节点后即可安装或核验全局资源。",
                    "Start the local rpi node to install or verify global resources.",
                );
                body.child(self.text(message, 13.0, palette.danger))
            })
            .when(!manifest.resources.is_empty() || !manifest.dependencies.is_empty(), |body| {
                body.child(self.plugin_review_section(self.tr("本机资源", "Local resources"))
                    .children(resources).children(dependencies))
            })
            .when(!rpidive_provider_labels.is_empty(), |body| {
                let reminder = self.tr(
                    "此插件包含 rpidive Provider。安装 Provider 程序后，仍需在系统设置中授予屏幕录制、辅助功能和输入监控权限。请在确认前核对 Provider 来源和当前节点 PATH。",
                    "This plugin declares rpidive Providers. After installing the Provider program, grant Screen Recording, Accessibility and Input Monitoring in system settings. Verify the Provider source and the current node PATH before confirming.",
                );
                body.child(
                    self.plugin_review_section(self.tr("rpidive Provider", "rpidive Providers"))
                        .child(self.text(reminder, 13.0, palette.warning))
                        .children(rpidive_provider_labels.iter().map(|label| {
                            self.plugin_review_row(label.clone(), self.tr("安装后由本机节点加载", "Loaded by the local node after installation"))
                        })),
                )
            })
            .when(native_code || manifest.background.is_some() || panel_permissions.is_some(), |body| {
                let warning = self.tr(
                    "原生扩展加载后拥有 rpi 进程的权限。请确认来源可信。",
                    "Native extensions run with the rpi process’s privileges when loaded. Verify the source before trusting it.",
                );
                body.child(self.plugin_review_section(self.tr("权限", "Permissions"))
                    .when(native_code, |section| section.child(self.text(warning, 13.0, palette.danger)))
                    .children(manifest.background.iter().flat_map(|bg| &bg.permissions).map(|permission| {
                        self.plugin_review_row(self.plugin_permission_description(permission), self.tr("后台", "Background"))
                    }))
                    .children(self.plugin_limits(manifest).into_iter().map(|label|self.text(label,13.0,palette.text)))
                    .children(panel_permissions))
            })
            .when(!manifest.contributions.is_empty(), |body| {
                body.child(self.plugin_review_section(self.tr("工作台入口", "Workbench entries")).children(entries))
            })
            .child(self.plugin_archive_details(preview, stage, cx));
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .when(
                error.is_some() && native_code && self.node.as_ref().is_some_and(Node::is_local),
                |bar| {
                    let name = extension_review::conflicting_extension(
                        manifest,
                        error.map(String::as_str).unwrap_or_default(),
                    );
                    bar.child(
                        self.dialog_button(
                            "show-plugin-extension",
                            self.tr("查看已安装扩展", "View installed extensions"),
                            true,
                            false,
                        )
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.dismiss_plugin_preview(cx);
                            shell.resource_search.clear();
                            shell.resource_search.buffer.replace(None, &name);
                            shell.change_catalog_view(
                                super::ResourceTab::Extensions,
                                false,
                                false,
                                cx,
                            );
                            shell.read_resource_catalog(cx);
                        })),
                    )
                },
            )
            .when_some(stage, |bar, stage| {
                bar.child(self.install_feedback(
                    "plugin-install-stage",
                    stage.label(self),
                    stage.feedback(),
                ))
            })
            .child(
                self.resource_form_actions()
                    .ml_auto()
                    .child(
                        self.dialog_button("cancel-plugin-preview", back, true, installed)
                            .h(px(44.0))
                            .px_4()
                            .text_sm()
                            .tab_index(0)
                            .on_click(cx.listener(|shell, _, _, cx| {
                                shell.dismiss_plugin_preview(cx);
                            })),
                    )
                    .when(!working && !installed, |row| {
                        row.child(
                            self.resource_confirm_button(
                                "confirm-plugin-tar",
                                confirm,
                                can_install,
                            )
                            .when(can_install, |button| {
                                button.on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.review_plugin_install(reinstall, window, cx)
                                }))
                            }),
                        )
                    }),
            );
        (body, actions)
    }

    fn plugin_review_section(&self, title: &str) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .border_t_1()
            .border_color(self.palette.line)
            .pt_3()
            .child(
                self.text(title.to_owned(), 14.0, self.palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
    }

    fn plugin_review_row(&self, label: String, action: &str) -> Div {
        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .items_baseline()
            .gap_x_3()
            .gap_y_1()
            .min_w_0()
            .child(self.text(label, 13.0, self.palette.text).min_w_0())
            .when(!action.is_empty(), |row| {
                row.child(self.text(action.to_owned(), 12.0, self.palette.muted))
            })
    }

    fn plugin_archive_details(
        &self,
        preview: &Preview,
        stage: Option<&InstallationStage>,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let open = self.resource_settings.plugins.details_open;
        let archive = &preview.archive;
        let manifest = archive.manifest();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(palette.line)
            .pt_2()
            .child(
                div().flex().child(
                    self.plugin_button(
                        "plugin-archive-details",
                        self.tr("归档详情", "Archive details"),
                        true,
                    )
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        13.0,
                        palette.muted,
                    ))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        let page = &mut shell.resource_settings.plugins;
                        page.details_open = !page.details_open;
                        cx.notify();
                    })),
                ),
            )
            .when(open, |body| {
                let digest = archive.sha256().to_owned();
                body.child(self.text(manifest.id.clone(), 12.0, palette.muted))
                    .child(
                        self.text(
                            preview
                                .source
                                .clone()
                                .unwrap_or_else(|| self.tr("本地 TAR", "Local TAR").into()),
                            12.0,
                            palette.muted,
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                self.text(format!("SHA-256 {digest}"), 12.0, palette.muted)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(
                                self.plugin_button(
                                    "copy-plugin-checksum",
                                    self.tr("复制校验值", "Copy checksum"),
                                    true,
                                )
                                .flex_none()
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(digest.clone()))
                                }),
                            ),
                    )
                    .children(manifest.dependencies.iter().filter_map(|item| {
                        let digest = item.sha256.as_deref()?;
                        Some(self.text(
                            format!("{} · SHA-256 {digest}", item.name),
                            12.0,
                            palette.muted,
                        ))
                    }))
                    .when_some(stage, |body, stage| match stage {
                        InstallationStage::Finished(Ok(lines)) => body.children(
                            lines
                                .iter()
                                .map(|line| self.text(line.clone(), 12.0, palette.muted)),
                        ),
                        _ => body,
                    })
            })
    }

    pub(in crate::shell) fn desktop_plugin_enabled(
        &mut self,
        id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let record = self
            .desktop_plugins
            .archives
            .records()
            .iter()
            .find(|r| r.manifest.id == id)
            .ok_or("Unknown installed plugin")?;
        if record.enabled == enabled {
            return Ok(serde_json::json!({"status":"unchanged","enabled":enabled}));
        }
        if self.resource_settings.plugins.pending.is_some() {
            return Err("Another plugin operation is running".into());
        }
        self.set_plugin_enabled(id.into(), enabled, cx);
        Ok(serde_json::json!({"status":"change_requested","id":id,"enabled":enabled}))
    }
    pub(in crate::shell) fn desktop_plugin_action(
        &mut self,
        action: &str,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        if action == "resources.list" {
            self.select_plugin_source(false, cx);
            return Ok(
                serde_json::json!({"resources":self.desktop_plugins.archives.records().iter().map(|r|serde_json::json!({"id":r.manifest.id,"name":r.manifest.name,"version":r.manifest.version,"enabled":r.enabled})).collect::<Vec<_>>()}),
            );
        }
        if action == "resources.refresh" {
            self.select_plugin_source(true, cx);
            self.refresh_plugin_page(cx);
            return Ok(serde_json::json!({"status":"refresh_requested"}));
        }
        let term = name.unwrap_or_default().trim();
        if action == "resources.install" && term.is_empty() {
            return Err("Missing plugin id".into());
        }
        if self.resource_search.buffer.text.trim() != term {
            self.resource_search.clear();
            self.resource_search.buffer.replace(None, term);
        }
        self.select_plugin_source(true, cx);
        let page = &self.resource_settings.plugins;
        let index = page.index.as_ref().and_then(|index| index.as_ref().ok());
        let mut verified = index.into_iter().flat_map(|index| &index.catalog.plugins);
        let portal = page.portal.as_ref().and_then(|result| result.as_ref().ok());
        let mut portal_entries = portal.into_iter().flat_map(|portal| &portal.items);
        if action == "resources.search" {
            let query = term.to_lowercase();
            let mut seen = std::collections::HashSet::new();
            let resources: Vec<_> = portal_entries
                .map(|entry| {
                    (
                        entry.name.as_str(),
                        entry.version.as_str(),
                        entry.tags.as_slice(),
                    )
                })
                .chain(
                    verified
                        .filter(|_| page.portal.as_ref().is_some_and(Result::is_err))
                        .filter(|entry| matches_plugin_query(&query, &[&entry.id, &entry.version]))
                        .map(|entry| (entry.id.as_str(), entry.version.as_str(), &[][..])),
                )
                .filter(|(id, ..)| seen.insert(canonical_plugin_id(id)))
                .map(|(id, version, tags)| {
                    serde_json::json!({
                        "id":id,"version":version,"tags":tags,
                        "desktopSupport":super::portal::desktop_support(tags),
                    })
                })
                .collect();
            let loading =
                page.portal_read.is_some() || (resources.is_empty() && page.index_read.is_some());
            if resources.is_empty()
                && !loading
                && let Some(Err(error)) = &page.portal
            {
                return Err(error.clone());
            }
            return Ok(serde_json::json!({"resources":resources,"loading":loading}));
        }
        if page.pending.is_some() {
            return Err("Another plugin operation is running".into());
        }
        let wanted = canonical_plugin_id(term);
        let portal_entry = portal_entries.find(|entry| canonical_plugin_id(&entry.name) == wanted);
        if let Some(position) = verified.position(|entry| {
            canonical_plugin_id(&entry.id) == wanted
                && portal_entry.is_none_or(|plugin| {
                    plugin.has_official_release() && plugin.version == entry.version
                })
        }) {
            self.preview_official_plugin(position, cx);
        } else if let Some(entry) = portal_entry.cloned() {
            if !entry.has_official_release() {
                return Err(
                    "No verified release is available for this plugin. See its catalog page."
                        .into(),
                );
            }
            self.preview_portal_plugin(entry, cx);
        } else if page.portal_read.is_some() || page.index_read.is_some() {
            return Ok(serde_json::json!({"status":"loading","retry":true}));
        } else {
            return Err("Unknown official plugin id".into());
        }
        Ok(serde_json::json!({"status":"preparing_trust_preview","id":term}))
    }

    pub(in crate::shell) fn desktop_archive_preview(
        &mut self,
        source: &str,
        cx: &mut Context<Self>,
    ) -> Result<serde_json::Value, String> {
        let project = self
            .project
            .and_then(|i| self.snapshot.projects.get(i))
            .ok_or("No project selected")?;
        let root = std::path::Path::new(&project.path);
        let archive = root.join(super::super::desktop_tools::project_file(
            &project.path,
            source,
        )?);
        if self.resource_settings.plugins.pending.is_some() {
            return Err("Another plugin operation is running".into());
        }
        let offset = self.resource_settings.scroll.offset();
        let background = cx.background_executor().clone();
        self.resource_settings.plugins.pending = Some(cx.spawn(async move |this, cx| {
            let result = background
                .spawn(async move {
                    Archive::read(&archive, HOST_VERSION).map(|(archive, bytes)| {
                        Arc::new(Preview {
                            archive,
                            bytes,
                            source: None,
                        })
                    })
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                shell.resource_settings.plugins.pending = None;
                match result {
                    Ok(preview) => shell.show_plugin_preview(preview, offset, cx),
                    Err(error) => shell.resource_settings.plugins.notice = Some(Err(error)),
                }
                cx.notify();
            });
        }));
        Ok(serde_json::json!({"status":"preparing_trust_preview"}))
    }
    fn pick_plugin(&mut self, cx: &mut Context<Self>) {
        let offset = self.resource_settings.scroll.offset();
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() {
            return;
        }
        page.notice = None;
        page.preview = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tr("选择插件 TAR", "Choose Plugin TAR").into()),
        });
        let background = cx.background_executor().clone();
        self.resource_settings.plugins.pending = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let selection = picker
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                let Some(path) = selection.and_then(|mut paths| paths.pop()) else {
                    return Ok(None);
                };
                background
                    .spawn(async move {
                        Archive::read(&path, HOST_VERSION).map(|(archive, bytes)| {
                            Some(Arc::new(Preview {
                                archive,
                                bytes,
                                source: None,
                            }))
                        })
                    })
                    .await
            }
            .await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                match result {
                    Ok(Some(preview)) => shell.show_plugin_preview(preview, offset, cx),
                    Ok(None) => {}
                    Err(error) => page.notice = Some(Err(error)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn export_plugin(&mut self, record: Record, cx: &mut Context<Self>) {
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() {
            return;
        }
        page.notice = None;
        let filename = format!("{}-{}.tar", record.manifest.id, record.manifest.version);
        let directory = std::env::current_dir().unwrap_or_default();
        let picker = cx.prompt_for_new_path(&directory, Some(&filename));
        let pick_error = self.tr(
            "无法选择插件保存位置。",
            "Could not choose a location for the plugin.",
        );
        let missing = self.tr(
            "找不到原始归档。请重新导入原始 TAR 后再导出。",
            "The original archive is unavailable. Import the original TAR again to enable export.",
        );
        let exists = self.tr(
            "文件已存在，请选择新的文件名。",
            "The file already exists. Choose a new filename.",
        );
        let success = self.tr("插件 TAR 已导出。", "Plugin TAR exported.");
        let background = cx.background_executor().clone();
        self.resource_settings.plugins.pending = Some(cx.spawn(async move |this, cx| {
            let notice =
                match picker.await {
                    Ok(Ok(Some(path))) => Some(
                        match background
                            .spawn(async move {
                                work_host::plugins::Store::export_archive(&record, &path)
                            })
                            .await
                        {
                            Ok(()) => Ok(vec![success.to_owned()]),
                            Err(ExportError::MissingArchive) => Err(missing.to_owned()),
                            Err(ExportError::DestinationExists) => Err(exists.to_owned()),
                            Err(ExportError::Failed(error)) => Err(error),
                        },
                    ),
                    Ok(Ok(None)) => None,
                    _ => Some(Err(pick_error.to_owned())),
                };
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                page.notice = notice;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn install_plugin(
        &mut self,
        preview: Arc<Preview>,
        previous: Option<Record>,
        reinstall: bool,
        cx: &mut Context<Self>,
    ) {
        let page = &self.resource_settings.plugins;
        if !page.can_install(&preview.archive)
            || page
                .preview
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(current, &preview))
        {
            return;
        }
        // Fork portal whitelist: a NEW plugin install must be listed in the
        // bundled plugin whitelist. Updates of an installed plugin
        // (`previous` set) and local TAR reinstalls stay exempt, matching
        // the portal whitelist lifecycle rules.
        if !reinstall
            && previous.is_none()
            && !plugin_whitelist_allowed(&preview.archive.manifest().id)
        {
            self.resource_settings.plugins.notice = Some(Err(self.tr(
                "该插件未包含在捆绑白名单中，无法新装。",
                "This plugin is not listed in the bundled whitelist and cannot be newly installed.",
            ).to_owned()));
            return;
        }
        let Ok(client) = plugin_resource_client(&preview, "Local node unavailable") else {
            return;
        };
        let installed_resource = self.tr("已安装", "Installed");
        let reused_resource = self.tr("已复用", "Reused");
        let (registering, phase) = tokio::sync::oneshot::channel();
        self.run_plugin_write(Some((preview.clone(), phase)), cx, move || {
            let (store, resources) =
                save_plugin_archive(&preview, previous.as_ref(), client, reinstall, || {
                    let _ = registering.send(());
                })?;
            let notice = resources
                .into_iter()
                .map(|resource| {
                    let kind = kind_name(resource.kind);
                    let action = if resource.reused {
                        reused_resource
                    } else {
                        installed_resource
                    };
                    format!(
                        "{kind} {} · {action} · SHA-256 {}",
                        resource.name, resource.sha256
                    )
                })
                .collect();
            Ok((store, notice))
        });
    }

    fn revoke_plugin_panel_grants(
        &mut self,
        record: work_host::plugins::Record,
        cx: &mut Context<Self>,
    ) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        let notice = self.tr(
            "已撤销插件授权。重新导入归档可再次授权。",
            "Plugin grants revoked. Import the archive to grant access again.",
        );
        self.run_plugin_write(None, cx, move || {
            work_host::plugins::Store::revoke_inspector_grants(&record)
                .map(|store| (Store(store), vec![notice.to_owned()]))
        });
    }

    fn set_plugin_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        let message = if enabled {
            self.tr("已启用工作台插件。", "Workbench plugin enabled.")
        } else {
            self.tr("已停用工作台插件。", "Workbench plugin disabled.")
        };
        self.run_plugin_write(None, cx, move || {
            work_host::plugins::Store::change(&id, Some(enabled), HOST_VERSION)
                .map(|store| (Store(store), vec![message.to_owned()]))
        });
    }

    fn run_plugin_write(
        &mut self,
        installation: Option<(Arc<Preview>, tokio::sync::oneshot::Receiver<()>)>,
        cx: &mut Context<Self>,
        action: impl FnOnce() -> Result<(Store, Vec<String>), String> + Send + 'static,
    ) {
        let background = cx.background_executor().clone();
        let page = &mut self.resource_settings.plugins;
        page.notice = None;
        let (preview, phase) = match installation {
            Some((preview, phase)) => (Some(preview), Some(phase)),
            None => (None, None),
        };
        let digest = preview
            .as_ref()
            .map(|preview| preview.archive.sha256().to_owned());
        let task = cx.spawn(async move |this, cx| {
            let (started, start) = tokio::sync::oneshot::channel();
            let write = background.spawn(async move {
                let _registry = PLUGIN_WRITES.lock().await;
                let _ = started.send(());
                action()
            });
            if start.await.is_ok() && digest.is_some() {
                let _ = this.update(cx, |shell, cx| {
                    if let Some(job) = shell
                        .resource_settings
                        .plugins
                        .installing(digest.as_deref())
                    {
                        job.stage = InstallationStage::Installing;
                        cx.notify();
                    }
                });
            }
            if let Some(phase) = phase
                && phase.await.is_ok()
            {
                let _ = this.update(cx, |shell, cx| {
                    if let Some(job) = shell
                        .resource_settings
                        .plugins
                        .installing(digest.as_deref())
                    {
                        job.stage = InstallationStage::Registering;
                        cx.notify();
                    }
                });
            }
            let result = write.await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                if let Some(job) = page.installing(digest.as_deref()) {
                    job.stage = InstallationStage::Finished(
                        result
                            .as_ref()
                            .map(|(_, notice)| notice.clone())
                            .map_err(Clone::clone),
                    );
                    job.task = None;
                } else if digest.is_none() {
                    page.pending = None;
                }
                match result {
                    Ok((store, notice)) => {
                        if digest.is_none() {
                            page.notice = Some(Ok(notice));
                        }
                        shell.publish_plugin_store(store, cx);
                    }
                    Err(error) if digest.is_none() => page.notice = Some(Err(error)),
                    Err(_) => {}
                }
                if digest.is_some() && shell.node.as_ref().is_some_and(Node::is_local) {
                    shell.resource_settings.pending = None;
                    shell.resource_settings.catalog = None;
                    shell.read_resource_catalog(cx);
                }
                cx.notify();
            });
        });
        if let Some(preview) = preview {
            page.installations
                .retain(|job| job.preview.archive.sha256() != preview.archive.sha256());
            if page.installations.len() >= MAX_PLUGIN_INSTALLATIONS
                && let Some(old) = page.installations.iter().position(|job| job.task.is_none())
            {
                page.installations.remove(old);
            }
            page.installations.push(Installation {
                preview,
                stage: InstallationStage::Queued,
                task: Some(task),
            });
        } else {
            page.pending = Some(task);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plugin_whitelist_gate_matches_the_bundled_list() {
        // Every bundled plugin name passes its own gate …
        for name in portal_whitelist::PORTAL_WHITELIST.plugins.iter() {
            assert!(
                plugin_whitelist_allowed(name),
                "bundled plugin {name} must pass its own gate"
            );
        }
        // … and while the whitelist is active, an unlisted fictional name is
        // rejected (property-based: no reasonable whitelist edit lists it).
        if portal_whitelist::active() {
            assert!(!plugin_whitelist_allowed("not-listed-plugin-fixture"));
        }
    }

    #[tokio::test]
    async fn official_update_checks_the_archive_before_offering_a_legacy_id_upgrade() {
        let url = reqwest::Url::parse("https://example.test/plugin-index.json").unwrap();
        let record: Record = serde_json::from_value(json!({
            "manifest":{"schemaVersion":1,"id":"pi-rust.review-workbench","version":"1.0.0","name":"Review","engines":{"work":"*"}},
            "source":url.as_str(),"sha256":"a".repeat(64),"enabled":true
        })).unwrap();
        let mut index = OfficialIndex { url, compatible:Default::default(), catalog: serde_json::from_value(json!({
            "schemaVersion":1,"plugins":[{"id":"review-workbench","version":"1.1.0","sha256":"b".repeat(64),"size":512}]
        })).unwrap() };
        assert!(index.update_for(&record).is_none());
        let installed = std::slice::from_ref(&record);
        index.compatible = index.check_updates(installed, |_| async { false }).await;
        assert!(index.update_for(&record).is_none());
        index.compatible = index
            .check_updates(installed, |i| async move { i == 0 })
            .await;
        assert!(index.update_for(&record).is_some());
        let mut development = record.clone();
        development.development = true;
        assert!(index.update_for(&development).is_none());
        assert!(
            index
                .check_updates(&[development], |_| async { panic!("unexpected download") })
                .await
                .is_empty()
        );
    }

    #[cfg(feature = "ui-tests")]
    #[gpui::test]
    fn official_plugin_list_hides_plugins_outside_the_whitelist(cx: &mut gpui::TestAppContext) {
        use crate::{Workbench, data::Snapshot, shell::resource_settings::ResourceTab};
        use gpui::{px, size};
        let allowed = portal_whitelist::PORTAL_WHITELIST
            .plugins
            .first()
            .copied()
            .unwrap_or("rpi-todo");
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::updates::Updates::initialize(vec![], cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Shell::new(Snapshot::fixture(), None, window.appearance(), cx));
            crate::prepare_node_view(&view, window, cx, false);
            Workbench::root(view, window, cx)
        });
        cx.simulate_resize(size(px(1200.), px(1000.)));
        let view = cx.update(|window, cx| {
            let view = Workbench::from_window(window, cx)
                .unwrap()
                .read(cx)
                .active();
            view.update(cx, |shell, cx| {
                shell.open_resource_catalog_settings(window, cx);
                shell.resource_tab = Some(ResourceTab::Plugins);
                shell.resource_settings.catalog = Some(Err(()));
                let mut portal: catalog::PortalPage = serde_json::from_value(json!({
                    "items": [
                        {
                            "name": allowed,
                            "version": "1.0.0",
                            "type": "plugin",
                            "official": true,
                            "repository": "https://github.com/pi-rust/rpi-plugins",
                        },
                        {
                            "name": "not-listed-plugin-fixture",
                            "version": "1.0.0",
                            "type": "plugin",
                            "official": false,
                        },
                    ],
                    "meta": {"page": 1, "perPage": 24, "total": 2},
                }))
                .unwrap();
                filter_plugin_portal(&mut portal);
                let page = &mut shell.resource_settings.plugins;
                page.installed = false;
                page.portal_read = None;
                page.index_read = None;
                page.pending = None;
                page.index = None;
                page.portal = Some(Ok(portal));
                cx.notify();
            });
            view
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("plugin-portal-card-0").is_some());
        if portal_whitelist::active() {
            assert!(cx.debug_bounds("plugin-portal-card-1").is_none());
        }
        // Release index fallback follows the same whitelist gate.
        cx.update(|_window, cx| {
            view.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.portal = Some(Err("portal unavailable".into()));
                page.index = Some(Ok(Arc::new(OfficialIndex {
                    url: reqwest::Url::parse(
                        "https://github.com/pi-rust/rpi-plugins/releases/download/v1/plugin-index.json"
                    ).unwrap(),
                    catalog: serde_json::from_value(json!({
                        "schemaVersion": 1,
                        "plugins": [
                            {
                                "id": allowed,
                                "version": "1.0.0",
                                "sha256": "a".repeat(64),
                                "size": 512,
                            },
                            {
                                "id": "not-listed-plugin-fixture",
                                "version": "1.0.0",
                                "sha256": "b".repeat(64),
                                "size": 512,
                            },
                        ],
                    })).unwrap(),
                    compatible: Default::default(),
                })));
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("plugin-index-card-0").is_some());
        if portal_whitelist::active() {
            assert!(cx.debug_bounds("plugin-index-card-1").is_none());
        }
    }
}
