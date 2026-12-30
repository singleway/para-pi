//! Project operations for an already-authorized workspace. Resolve the registered
//! project through the owner; never open a second registry or a native host.
use super::{
    LocalError, LocalWorkspace, SessionSummary, WireEvent, WorkspaceError, WorkspaceEventStream,
    decode, local, service,
};
use futures_util::{StreamExt, stream};
use serde_json::Value;
use tokio::sync::watch;

/// Native session metadata uses the same wire types as the standalone service.
pub use service::MetadataRequest;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct BrowserPreferences {
    #[serde(flatten)]
    pub preferences: super::SessionPreferences,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

/// Browser-only projection. The shared desktop, mobile and ACP summary stays unchanged.
#[derive(serde::Serialize)]
pub struct BrowserSession {
    #[serde(flatten)]
    pub summary: SessionSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
}

pub enum ProjectContent {
    Json(Value),
    Binary {
        media_type: &'static str,
        bytes: Vec<u8>,
    },
}

#[derive(Clone, Copy)]
pub enum ProjectRead<'a> {
    Directory,
    Text,
    Image,
    Document,
    Download,
    Related(&'a str),
}

pub use rpi_extcore::{resources::ResourceScope, workspace::UPLOAD_LIMIT};

// The API exposes the configured parent only when creating projects is granted.
impl LocalWorkspace {
    #[must_use]
    pub fn projects_root(&self) -> &std::path::Path {
        &self.inner.projects_root
    }
}

impl LocalWorkspace {
    /// # Errors
    /// Returns the owner's project, checkout, type or size error.
    pub async fn read_project_content(
        &self,
        project: &str,
        root: &str,
        path: &str,
        read: ProjectRead<'_>,
    ) -> Result<ProjectContent, WorkspaceError> {
        let owner = self.project_service(project)?;
        let query = service::FileQuery {
            path: path.into(),
            root: root.into(),
            staged: false,
        };
        let id = project.to_owned();
        let json = match read {
            ProjectRead::Directory => decode(service::project_files(&owner, id, query).await)?,
            ProjectRead::Text => decode(service::project_file(&owner, id, query).await)?,
            ProjectRead::Related(session) => decode(
                service::project_related_files(
                    &owner,
                    id,
                    service::RelatedFilesQuery {
                        session_id: session.into(),
                    },
                )
                .await,
            )?,
            ProjectRead::Image => match service::project_image(&owner, id, query).await {
                Ok(image) => {
                    return Ok(ProjectContent::Binary {
                        media_type: image.media_type,
                        bytes: image.bytes,
                    });
                }
                Err(error) => decode(error)?,
            },
            ProjectRead::Document => match service::project_document(&owner, id, query).await {
                Ok(doc) => {
                    return Ok(ProjectContent::Binary {
                        media_type: doc.media_type,
                        bytes: doc.bytes,
                    });
                }
                Err(error) => decode(error)?,
            },
            ProjectRead::Download => match service::project_download(&owner, id, query).await {
                Ok(file) => {
                    return Ok(ProjectContent::Binary {
                        media_type: "application/octet-stream",
                        bytes: file.bytes,
                    });
                }
                Err(error) => decode(error)?,
            },
        };
        Ok(ProjectContent::Json(json))
    }

    /// # Errors
    /// The core validates the name, size and unique upload destination.
    pub async fn stage_project_upload(
        &self,
        project: &str,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<Value, WorkspaceError> {
        let owner = self.project_service(project)?;
        decode(service::upload_project_file(&owner, project.into(), name.into(), bytes).await)
    }

    /// Query only the host that supplied the snapshot. No implicit re-open.
    /// # Errors
    /// Returns a conflict if the owner has changed since the snapshot.
    pub async fn live_commands(
        &self,
        session: &str,
        epoch: Option<&str>,
    ) -> Result<Vec<String>, WorkspaceError> {
        let (_, host) = self.observer_host(session).await?;
        if epoch.is_some_and(|expected| expected != host.event_epoch().to_string()) {
            return Err(super::LocalError::Service {
                kind: super::ReplyKind::Conflict,
                message: "Session host changed".into(),
            }
            .into());
        }
        Ok(self.native_access(&host).supported_commands)
    }
}

fn invalidation(name: &str) -> WireEvent {
    WireEvent {
        id: None,
        seq: None,
        event_type: name.to_owned(),
        data: serde_json::json!({}),
    }
}

fn changes(mut receiver: watch::Receiver<()>) -> impl futures_core::Stream<Item = ()> + Send {
    async_stream::stream! { while receiver.changed().await.is_ok() {yield ();} }
}

impl LocalWorkspace {
    /// # Errors
    /// Propagates the same errors as the standard session listing.
    pub async fn browser_sessions(&self) -> Result<Vec<BrowserSession>, WorkspaceError> {
        let mut tags = std::collections::HashMap::new();
        let sessions = self.list_sessions(Some(&mut tags)).await?;
        Ok(sessions
            .into_iter()
            .map(|summary| BrowserSession {
                tags: tags.remove(&summary.session_id),
                summary,
            })
            .collect())
    }

    fn inventory_receivers(
        &self,
        topology: &mut watch::Receiver<()>,
    ) -> Result<Vec<watch::Receiver<()>>, WorkspaceError> {
        let state = local(self.lock())?;
        topology.borrow_and_update();
        Ok(state
            .services
            .values()
            .map(|service| service.subscribe_session_changes())
            .collect())
    }

    /// Coalesced invalidations. Rebuild subscriptions when the project/service set
    /// changes. Subscribe before emitting the initial event to close the read gap.
    pub fn inventory_events(&self) -> WorkspaceEventStream {
        let workspace = self.clone();
        Box::pin(async_stream::try_stream! {
            let mut topology = workspace.inner.inventory.subscribe();
            loop {
                let mut receivers = workspace.inventory_receivers(&mut topology)?;
                receivers.push(workspace.inner.agents.changes()?);
                let mut observed = stream::select_all(
                    receivers.into_iter().map(|rx| Box::pin(changes(rx)))
                );
                // Reconnects and topology changes also invalidate the project tree.
                let mut initial = invalidation("sessions_changed");
                initial.data = serde_json::json!({"projectsChanged": true});
                yield initial;
                loop {
                    tokio::select! {
                        _ = topology.changed() => break,
                        Some(()) = observed.next() => yield invalidation("sessions_changed"),
                    }
                }
            }
        })
    }

    /// Observe one live session with optional inventory and queue invalidations.
    /// # Errors
    /// A host replacement requires a fresh snapshot.
    pub async fn browser_events(
        &self,
        id: &str,
        after: Option<u64>,
        epoch: Option<&str>,
        push: bool,
    ) -> Result<WorkspaceEventStream, WorkspaceError> {
        if !push {
            return self.observe_events_from(id, after, epoch).await;
        }
        let (service, host) = self.observer_host(id).await?;
        let queue = service.subscribe_queue_changes(id).await;
        let mut events = self.observe_events_from(id, after, epoch).await?;
        if service
            .live_session(id)
            .await
            .is_none_or(|now| !std::sync::Arc::ptr_eq(&now, &host))
        {
            return Err(LocalError::Service {
                kind: super::ReplyKind::Conflict,
                message: "Session host changed".into(),
            }
            .into());
        }
        let mut inventory = self.inventory_events();
        Ok(Box::pin(async_stream::try_stream! {
            let Some(ready) = events.next().await else { return; };
            yield ready?;
            let mut queue = Box::pin(stream::iter(queue).flat_map(changes));
            yield invalidation("queue_changed");
            loop {
                let item = tokio::select! {
                    event = events.next() => event,
                    Some(event) = inventory.next() => Some(event),
                    Some(()) = queue.next() => Some(Ok(invalidation("queue_changed"))),
                };
                let Some(item) = item else { break; };
                let event = item?;
                let terminal = event.event_type == "host_closed";
                yield event;
                if terminal { break; }
            }
        }))
    }

    /// Bounded preview through the core's read-only native preview command.
    /// # Errors
    /// The registry and checkout must still belong to this workspace.
    pub async fn saved_preview(&self, id: &str) -> Result<Option<Value>, WorkspaceError> {
        if self.contains_agent_session(id)? {
            return Ok(None);
        }
        let owner = self.session_service(id)?;
        let _read = self.native_read(id).await?;
        decode(service::session_preview(&owner, id.to_owned()).await)
    }

    /// Subscribe to the current child snapshot and the same host's bounded replay.
    /// # Errors
    /// Unsupported hosts and retired sessions do not get started for this read.
    pub async fn browser_child_events(
        &self,
        id: &str,
    ) -> Result<WorkspaceEventStream, WorkspaceError> {
        use service::{
            tool_program_live::ChildStreamItem,
            tool_program_queries::{ChildPageQuery, Direction},
        };
        // Field limits of the existing HTTP child snapshot profile.
        const CHILD_LIMIT: usize = 8;
        const CHILD_BYTES: usize = 32 * 1024;
        let (owner, _host) = self.observer_host(id).await?;
        let query = service::ChildSnapshotQuery {
            children: ChildPageQuery {
                leaf_id: None,
                cursor: None,
                direction: Direction::NewestFirst,
                limit: CHILD_LIMIT,
                max_bytes: CHILD_BYTES,
            },
            phase_limit: CHILD_LIMIT,
        };
        let mut subscription = match service::child_subscription(&owner, id.into(), query).await {
            Ok(sub) => sub,
            Err((kind, value)) => {
                return Err(LocalError::Service {
                    kind,
                    message: value["error"]
                        .as_str()
                        .unwrap_or("child_stream_unavailable")
                        .into(),
                }
                .into());
            }
        };
        Ok(Box::pin(async_stream::try_stream! {
            let frame = |kind: &str, seq: u64, data: Value| WireEvent {
                id: Some(seq.to_string()), seq: Some(seq), event_type: kind.into(), data,
            };
            let snapshot = subscription.snapshot();
            yield frame("tool_program_child_snapshot", snapshot.last_seq, serde_json::to_value(snapshot).map_err(LocalError::from)?);
            while let Some(item) = subscription.next().await {
                let (kind, seq) = match &item {
                    ChildStreamItem::Update { seq, .. } => ("tool_program_child_update", *seq),
                    ChildStreamItem::ResyncRequired { seq, .. } => ("resync_required", *seq),
                };
                yield frame(kind, seq, serde_json::to_value(item).map_err(LocalError::from)?);
            }
        }))
    }
}

#[derive(serde::Serialize)]
pub struct BrowserProject {
    #[serde(flatten)]
    pub project: super::Project,
    archived: bool,
}

impl LocalWorkspace {
    /// # Errors
    /// Returns errors from the existing project catalog.
    pub async fn browser_projects(&self) -> Result<Vec<BrowserProject>, WorkspaceError> {
        let entries = self.projects().await?;
        let aliases = local(self.lock())?;
        let archived = aliases
            .registered_projects()
            .filter(|a| a.web_archived)
            .map(|a| a.path.as_path())
            .collect::<std::collections::HashSet<_>>();
        Ok(entries
            .into_iter()
            .map(|project| BrowserProject {
                archived: archived.contains(std::path::Path::new(&project.path)),
                project,
            })
            .collect())
    }

    /// Change only the Web sidebar grouping. The desktop keeps its registration.
    /// # Errors
    /// Fails when a project has been removed or its preferences cannot be saved.
    pub fn set_browser_archive(
        &self,
        id: &str,
        archived: bool,
    ) -> Result<BrowserProject, WorkspaceError> {
        let mut state = local(self.lock())?;
        let mut aliases = state.aliases.clone();
        let alias = aliases
            .iter_mut()
            .find(|a| {
                a.removed_project_id.is_none() && self.public_project(a).is_ok_and(|p| p.id == id)
            })
            .ok_or_else(|| LocalError::NotFound(id.to_owned()))?;
        let project = self.public_project(alias)?;
        alias.web_archived = archived;
        self.save_aliases(&aliases)?;
        state.aliases = aliases;
        self.inner.inventory.send_replace(());
        Ok(BrowserProject { project, archived })
    }

    /// # Errors
    /// Returns the resource worker's error without applying any selection.
    pub async fn browser_resource_catalog(
        &self,
        id: &str,
        scope: ResourceScope,
    ) -> Result<Value, WorkspaceError> {
        let service = self.project_service(id)?;
        let _permit = self
            .inner
            .resource_workers
            .acquire()
            .await
            .map_err(|_| LocalError::Shutdown)?;
        decode(service.resource_catalog(id.to_owned(), scope).await)
    }
}
