//! Choose a local working directory for new and Help conversations.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{Context, PathPromptOptions, PromptButton, PromptLevel, Window, prelude::*};

use super::{
    SessionCreation, Shell,
    collaboration::other_nodes,
    project_management::{Registration, ResultState},
    workbench::Workbench,
};

// Scratch child names use YYYYMMDD plus the first 12 UUID hex characters.
const SCRATCH_CHILD_DATE_LEN: usize = 8;
const SCRATCH_CHILD_ID_LEN: usize = 12;
#[cfg(windows)]
// Win32 FILE_ATTRIBUTE_REPARSE_POINT, required for the directory safety check.
const WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

pub(super) fn default_scratch_directory() -> Option<PathBuf> {
    work_client::native_config_directory().map(|root| root.join("scratch"))
}

pub(super) fn valid_directory_path(path: &str) -> bool {
    Path::new(path).is_absolute() && !path.chars().any(char::is_control)
}

pub(super) fn scratch_directory(path: &Path) -> std::io::Result<String> {
    let text = path
        .to_str()
        .filter(|path| valid_directory_path(path))
        .ok_or_else(|| std::io::Error::other("Invalid scratch project path"))?;
    std::fs::create_dir_all(path)?;
    let metadata = path.symlink_metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(std::io::Error::other(
                "Scratch directory is a reparse point",
            ));
        }
    }
    if !metadata.is_dir() {
        return Err(std::io::Error::other("Invalid scratch project directory"));
    }
    Ok(text.to_owned())
}

// Generate the folder before the first session ID exists. The node creates the
// child exclusively and persists its canonical path as an ordinary project.
pub(super) fn scratch_child() -> String {
    let date = chrono::Local::now().format("%Y%m%d");
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{date}-{}", &id[..SCRATCH_CHILD_ID_LEN])
}

// This name is only a hint for the cleanup notice, never permission to remove files.
pub(super) fn is_scratch_child(path: &str) -> bool {
    let Some((date, id)) = path
        .rsplit(['/', '\\'])
        .next()
        .and_then(|leaf| leaf.strip_prefix("scratch-"))
        .and_then(|name| name.split_once('-'))
    else {
        return false;
    };
    date.len() == SCRATCH_CHILD_DATE_LEN
        && date.bytes().all(|b| b.is_ascii_digit())
        && id.len() == SCRATCH_CHILD_ID_LEN
        && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Shell {
    pub(super) fn scratch_project_path(&self) -> Option<PathBuf> {
        self.preferences
            .scratch_project_directory
            .as_deref()
            .map(PathBuf::from)
            .or_else(default_scratch_directory)
    }

    pub(super) fn sidebar_help_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = !self.directory_pending && !self.creation.in_flight();
        self.navigation_tooltip(
            self.navigation_control(
                self.icon_button("desktop-help", "circle-help", 30.0),
                enabled,
            )
            .h(gpui::px(30.0))
            .when(enabled, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| shell.open_help(window, cx)))
            })
            .when(!enabled, |button| button.opacity(0.6).cursor_default()),
            self.tr("使用帮助", "Help"),
        )
    }

    fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.node.as_ref().is_some_and(crate::data::Node::is_local) {
            self.choose_conversation_directory(SessionCreation::Help, window, cx);
        } else if let Some(local) = other_nodes(window, Some(cx.entity_id()), cx)
            .into_iter()
            .find(|node| node.local)
        {
            self.dismiss_drawer(window);
            Workbench::switch_to(local.view, window, cx, |shell, window, cx| {
                shell.choose_conversation_directory(SessionCreation::Help, window, cx);
            });
        } else {
            self.show_workbench_notice(
                self.tr(
                    "请先连接本机节点，再使用帮助。",
                    "Connect the local node to use Help.",
                ),
                Duration::from_secs(5),
                cx,
            );
        }
    }

    pub(super) fn choose_conversation_directory(
        &mut self,
        source: SessionCreation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.directory_pending || !self.navigation_keyboard_enabled() {
            return;
        }
        if let Some(reason) = self.project_registration_blocker() {
            self.show_workbench_notice(reason, Duration::from_secs(5), cx);
            return;
        }
        if !self.node.as_ref().is_some_and(crate::data::Node::is_local)
            || self.local_node_unavailable()
        {
            self.show_workbench_notice(
                self.tr("本机节点不可用。", "Local node unavailable."),
                Duration::from_secs(5),
                cx,
            );
            return;
        }
        self.exit_inspector_fullscreen(window);
        self.dismiss_drawer(window);
        let revision = self.navigation_revision;
        let scratch = self.scratch_project_path();
        let isolated = self.preferences.isolate_scratch_conversations;
        let project = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
            .filter(|project| !project.removed);
        let current_project = project.map(|project| project.id.clone());
        let mut choices = Vec::new();
        let mut detail = String::new();
        let scratch_choice = scratch.as_ref().map(|path| {
            detail = format!(
                "{}\n{}",
                if isolated {
                    self.tr(
                        "每次在此目录下新建独立子目录",
                        "Create a separate scratch folder under",
                    )
                } else {
                    self.tr("共用临时目录", "Shared scratch directory")
                },
                path.display()
            );
            choices.push(PromptButton::ok(if isolated {
                self.tr("新建临时目录", "New Scratch Folder")
            } else {
                self.tr("使用临时目录", "Use Scratch Directory")
            }));
            choices.len() - 1
        });
        let other_choice = choices.len();
        choices.push(PromptButton::new(
            self.tr("选择其他目录…", "Choose Another Folder…"),
        ));
        let current_choice = project.map(|project| {
            if !detail.is_empty() {
                detail.push_str("\n\n");
            }
            detail.push_str(&format!(
                "{}\n{}",
                self.tr("当前项目", "Current project"),
                project.path
            ));
            choices.push(PromptButton::new(
                self.tr("使用当前项目目录", "Use Current Project Folder"),
            ));
            choices.len() - 1
        });
        choices.push(PromptButton::cancel(self.tr("取消", "Cancel")));
        let prompt = window.prompt(
            PromptLevel::Info,
            self.tr(
                "选择对话使用的目录",
                "Choose a Folder for This Conversation",
            ),
            Some(&detail),
            &choices,
            cx,
        );
        let picker_title = self.tr("选择对话目录", "Choose a Conversation Folder");
        self.directory_pending = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let choice = prompt.await.ok();
            let mut picker_failed = false;
            let folder = if choice == Some(other_choice) {
                let picker = this.update_in(cx, |shell, window, cx| {
                    shell
                        .can_follow_directory_choice(revision, window, cx)
                        .then(|| {
                            cx.prompt_for_paths(PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: Some(picker_title.into()),
                            })
                        })
                });
                match picker {
                    Ok(Some(picker)) => match picker.await {
                        Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                        _ => {
                            picker_failed = true;
                            None
                        }
                    },
                    _ => None,
                }
            } else {
                None
            };
            let work = this.update_in(cx, |shell, window, cx| {
                shell.directory_pending = false;
                cx.notify();
                if !shell.can_follow_directory_choice(revision, window, cx) {
                    return None;
                }
                if choice.is_some() && choice == current_choice {
                    if let Some(index) = shell.snapshot.projects.iter().position(|project| {
                        !project.removed && Some(&project.id) == current_project.as_ref()
                    }) {
                        shell.create_project_session(index, source, window, cx);
                    }
                    return None;
                }
                let registration = if choice.is_some() && choice == scratch_choice {
                    Registration::Scratch {
                        name: shell.tr("临时项目", "Scratch Project").into(),
                        path: scratch?,
                        isolated,
                    }
                } else if let Some(folder) = folder {
                    let Some(path) = folder.to_str().filter(|path| valid_directory_path(path))
                    else {
                        shell.show_workbench_notice(
                            shell.tr("所选目录路径无效。", "The selected folder path is invalid."),
                            Duration::from_secs(5),
                            cx,
                        );
                        return None;
                    };
                    Registration::Register {
                        name: folder
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(|name| name.chars().take(50).collect::<String>())
                            .unwrap_or_else(|| shell.tr("对话目录", "Conversation Folder").into()),
                        path: path.to_owned(),
                    }
                } else {
                    if picker_failed {
                        shell.show_workbench_notice(
                            shell.tr(
                                "无法打开文件夹选择器。",
                                "Could not open the folder picker.",
                            ),
                            Duration::from_secs(5),
                            cx,
                        );
                    }
                    return None;
                };
                let node = shell.node.as_ref()?;
                shell.directory_pending = true;
                Some((source, node.register_project(registration)))
            });
            let Ok(Some((source, work))) = work else {
                return;
            };
            let result = work.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.directory_pending = false;
                cx.notify();
                let follow = shell.can_follow_directory_choice(revision, window, cx);
                let failure = match result {
                    Ok(ResultState::Registered(project)) => {
                        let index = shell.upsert_project(project.into());
                        if follow {
                            let id = shell.snapshot.projects[index].id.clone();
                            let node = shell.navigation_node_key();
                            if shell.preferences.navigation.archived(&node, &id) {
                                shell.set_project_archived(node, &id, false, cx);
                            }
                            shell.reveal_project_navigation(index);
                            shell.create_project_session(index, source, window, cx);
                        }
                        return;
                    }
                    Ok(ResultState::Rejected(error) | ResultState::Unverified(_, Some(error))) => {
                        error
                    }
                    Ok(ResultState::InvalidDirectory | ResultState::Unverified(_, None)) => shell
                        .tr(
                            "请检查本机目录权限和节点连接。",
                            "Check local folder permissions and the node connection.",
                        )
                        .into(),
                    Err(error) => error.to_string(),
                };
                if follow {
                    let title =
                        shell.tr("无法打开对话目录", "Could not open the conversation folder");
                    shell.show_workbench_notice(
                        format!("{title} · {failure}"),
                        Duration::from_secs(6),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn can_follow_directory_choice(
        &self,
        revision: u64,
        window: &Window,
        cx: &Context<Self>,
    ) -> bool {
        Workbench::shows(cx.entity_id(), window, cx)
            && self.navigation_revision == revision
            && self.navigation_keyboard_enabled()
            && self.project_registration_blocker().is_none()
            && self.node.as_ref().is_some_and(crate::data::Node::is_local)
            && !self.local_node_unavailable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn register_scratch(
        client: &work_client::WorkspaceClient,
        root: &Path,
        isolated: bool,
    ) -> work_client::Project {
        let request = Registration::Scratch {
            name: "Scratch Project".into(),
            path: root.to_owned(),
            isolated,
        };
        match request.run(client).await {
            ResultState::Registered(project) => project,
            ResultState::Rejected(error) => panic!("{error}"),
            _ => panic!("scratch project registration failed"),
        }
    }

    #[tokio::test]
    async fn scratch_projects_isolate_files_and_reuse_the_root_only_when_requested() {
        use work_client::WorkspaceClient;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let scratch = root.join("custom scratch");
        let data = root.join("node");
        let client =
            WorkspaceClient::local_rpc(std::env::current_exe().unwrap(), data.clone()).unwrap();
        let original = register_scratch(&client, &scratch, false).await;
        std::fs::write(scratch.join("old.txt"), "old").unwrap();
        let first = register_scratch(&client, &scratch, true).await;
        let second = register_scratch(&client, &scratch, true).await;
        assert_ne!(first.id, second.id);
        assert_ne!(first.id, original.id);
        assert_ne!(first.name, second.name);
        for project in [&first, &second] {
            let path = Path::new(&project.path);
            assert!(is_scratch_child(&project.path));
            assert_eq!(path.parent().unwrap().canonicalize().unwrap(), scratch);
            assert!(!path.join("old.txt").exists());
        }
        std::fs::write(Path::new(&first.path).join("output.txt"), "one").unwrap();
        assert!(!Path::new(&second.path).join("output.txt").exists());
        assert_eq!(
            register_scratch(&client, &scratch, false).await.id,
            original.id
        );
        assert_eq!(std::fs::read(scratch.join("old.txt")).unwrap(), b"old");
        client.shutdown().await;
        drop(client);
        let reopened = WorkspaceClient::local_rpc(std::env::current_exe().unwrap(), data).unwrap();
        let projects = reopened.projects().await.unwrap();
        for expected in [original, first, second] {
            assert!(
                projects
                    .iter()
                    .any(|p| p.id == expected.id && p.path == expected.path)
            );
        }
        reopened.shutdown().await;
    }

    #[tokio::test]
    async fn remote_scratch_request_cannot_create_a_local_directory() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("remote");
        let client = work_client::WorkspaceClient::new("http://127.0.0.1:1").unwrap();
        let request = Registration::Scratch {
            name: "Scratch".into(),
            path: path.clone(),
            isolated: true,
        };
        assert!(matches!(
            request.run(&client).await,
            ResultState::Rejected(_)
        ));
        assert!(!path.exists());
    }

    #[test]
    fn scratch_cleanup_hint_identifies_only_generated_folder_names() {
        let child = format!("scratch-{}", scratch_child());
        assert!(is_scratch_child(&format!(r"E:\work\scratch\{child}")));
        assert!(is_scratch_child(&format!("/projects/{child}")));
        assert!(!is_scratch_child("/projects/scratch"));
        assert!(!is_scratch_child(&format!("/projects/{child}/another")));
        assert!(!is_scratch_child(
            "/projects/scratch-20261201-not-a-project"
        ));
    }

    #[tokio::test]
    #[ignore = "requires an offline test runtime and isolated RPI_CODING_AGENT_DIR"]
    async fn isolated_scratch_sessions_and_forks_reopen_in_their_own_projects() {
        use work_client::WorkspaceClient;
        let executable = PathBuf::from(std::env::var_os("PARA_PI_SMOKE_BIN").unwrap());
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("node");
        let scratch = root.path().join("custom scratch");
        let client = WorkspaceClient::local_rpc(executable.clone(), data.clone()).unwrap();
        let mut expected = Vec::new();
        for _ in 0..2 {
            let project = register_scratch(&client, &scratch, true).await;
            let id = client
                .create_session_with_backend(Some(&project.id), "rpi")
                .await
                .unwrap();
            let fork = client
                .fork_session(&id, None, Some("scratch fork"))
                .await
                .unwrap();
            assert_eq!(fork.source_session_id.as_ref(), Some(&id));
            assert!(Path::new(&project.path).join(".rpi/sessions").is_dir());
            expected.push((project, id, fork.session_id));
        }
        assert_ne!(expected[0].0.id, expected[1].0.id);
        client.shutdown().await;
        drop(client);
        let reopened = WorkspaceClient::local_rpc(executable, data).unwrap();
        for (project, id, fork) in expected {
            for session in [&id, &fork] {
                let summary = reopened.open_session(session).await.unwrap();
                assert_eq!(summary.project_id.as_deref(), Some(project.id.as_str()));
            }
            let marker = Path::new(&project.path).join("keep.txt");
            std::fs::write(&marker, "keep").unwrap();
            reopened.delete_session(&id).await.unwrap();
            assert_eq!(std::fs::read(marker).unwrap(), b"keep");
            assert_eq!(
                reopened
                    .open_session(&fork)
                    .await
                    .unwrap()
                    .project_id
                    .as_ref(),
                Some(&project.id)
            );
        }
        reopened.shutdown().await;
    }

    #[test]
    fn scratch_reuses_the_configured_directory_without_clearing_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("new location").join("sessions");
        let first = scratch_directory(&path).unwrap();
        assert_eq!(Path::new(&first), path);
        let file = path.join("note.txt");
        std::fs::write(&file, "saved").unwrap();
        assert_eq!(scratch_directory(&path).unwrap(), first);
        assert_eq!(std::fs::read_to_string(file).unwrap(), "saved");
        assert!(scratch_directory(Path::new("relative")).is_err());
    }

    #[test]
    #[ignore = "requires a desktop-enabled PARA_PI_SMOKE_BIN and an isolated PARA_PI_CONFIG_DIR"]
    fn scratch_sessions_share_one_project_and_can_be_reopened() {
        use work_client::WorkspaceClient;
        let executable = std::path::PathBuf::from(std::env::var_os("PARA_PI_SMOKE_BIN").unwrap());
        let root = tempfile::tempdir_in(std::env::var_os("PARA_PI_CONFIG_DIR").unwrap()).unwrap();
        let data = root.path().join("node");
        let path = root.path().join("custom scratch");
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let client = WorkspaceClient::local_rpc(executable.clone(), data.clone()).unwrap();
                let mut ids = Vec::new();
                for _ in 0..2 {
                    let request = Registration::Scratch {
                        name: "Scratch Project".into(),
                        path: path.clone(),
                        isolated: false,
                    };
                    let ResultState::Registered(project) = request.run(&client).await else {
                        panic!("scratch registration failed");
                    };
                    ids.push(
                        client
                            .create_session_with_backend(Some(&project.id), "rpi")
                            .await
                            .unwrap(),
                    );
                }
                assert_ne!(ids[0], ids[1]);
                client.shutdown().await;
                drop(client);
                let reopened = WorkspaceClient::local_rpc(executable, data).unwrap();
                let projects = reopened.projects().await.unwrap();
                assert_eq!(projects.len(), 1);
                assert!(path.join(".rpi/sessions").is_dir());
                for id in ids {
                    let summary = reopened.open_session(&id).await.unwrap();
                    assert_eq!(summary.project_id.as_deref(), Some(projects[0].id.as_str()));
                    let tools = reopened.active_tools_state(&id).await.unwrap();
                    for expected in ["desktop-tools", "desktop-docs"] {
                        assert!(
                            tools.iter().any(|tool| tool == expected),
                            "missing {expected}"
                        );
                    }
                }
                reopened.shutdown().await;
            });
    }

    #[cfg(unix)]
    #[test]
    fn scratch_does_not_register_a_redirected_folder() {
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("scratch");
        std::os::unix::fs::symlink(root.path(), &link).unwrap();
        assert!(scratch_directory(&link).is_err());
    }
}
