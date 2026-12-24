//! Component calls use the same owner as native and HTTP workspace access.
use super::{LocalError, LocalWorkspace, WorkspaceError};
use work_component_api::{
    Action, Bundle, Call, InstallRequest, Installed, Manifest, Panel, UI_PROTOCOL, jobs,
};
use work_node_api::api::portal_whitelist;
use work_plugin_api::canonical_plugin_id;

impl LocalWorkspace {
    pub(crate) fn register_job_capabilities(&self) -> Result<(), LocalError> {
        // The client resolves actions through the component catalog before calling a handler.
        let host = &self.inner.components;
        let mut actions = std::collections::BTreeMap::new();
        for &(name, operation) in jobs::OPERATIONS {
            host.register_capability(name, true, self.inner.jobs.handler(operation))
                .map_err(LocalError::Initialization)?;
            actions.insert(
                name.to_owned(),
                Action {
                    capability: name.to_owned(),
                    local_only: true,
                },
            );
        }
        let entry = "index.html";
        let manifest = Manifest {
            schema_version: 1,
            id: jobs::COMPONENT_ID.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            title: jobs::COMPONENT_ID.into(),
            description: String::new(),
            runtime: None,
            rpidive_providers: vec![],
            panels: vec![Panel {
                id: "jobs".into(),
                title: jobs::COMPONENT_ID.into(),
                slot: "settings".into(),
                entry: entry.into(),
                protocol: UI_PROTOCOL,
            }],
            actions,
        };
        // Component schema 1 requires a document. Only the desktop plugin owns the task editor.
        let files = [(entry.to_owned(), format!("<h1>{}</h1>", jobs::COMPONENT_ID))].into();
        let bundle = Bundle::new(manifest, files).map_err(LocalError::Initialization)?;
        host.register_builtin(bundle)
            .map_err(LocalError::Initialization)
    }

    pub(crate) fn register_rpidive_capabilities(&self) -> Result<(), LocalError> {
        for capability in [
            "node.rpidive.providers.list",
            "node.rpidive.status",
            "node.rpidive.session.create",
            "node.rpidive.session.get",
            "node.rpidive.session.stop",
            "node.rpidive.observe",
            "node.rpidive.act",
            "node.rpidive.events.subscribe",
            "node.rpidive.events.poll",
        ] {
            self.inner
                .components
                .register_capability(capability, true, self.inner.rpidive.handler(capability))
                .map_err(LocalError::Initialization)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn component_host(&self) -> &work_component_api::host::Host {
        &self.inner.components
    }

    pub fn component_catalog(&self) -> Result<Vec<Installed>, WorkspaceError> {
        drop(self.lock()?);
        self.inner
            .components
            .catalog()
            .map_err(|e| LocalError::InvalidInput(e).into())
    }
    pub fn component_panel(&self, id: &str, panel: &str) -> Result<String, WorkspaceError> {
        drop(self.lock()?);
        self.inner
            .components
            .panel(id, panel)
            .map_err(|e| LocalError::InvalidInput(e).into())
    }
    pub fn component_call(
        &self,
        id: &str,
        call: Call,
        local: bool,
    ) -> Result<serde_json::Value, WorkspaceError> {
        drop(self.lock()?);
        self.inner
            .components
            .call(id, call, local)
            .map_err(|e| LocalError::InvalidInput(e).into())
    }
    /// Fork portal whitelist gate for component installs. `POST /components`
    /// is reachable by any authenticated session, so a NEW component id must
    /// be listed in the bundled plugin whitelist (raw or canonical form).
    /// Installed components stay exempt so whitelist edits cannot strand
    /// existing installs; a disabled whitelist passes everything through.
    fn component_whitelist_allowed(&self, id: &str) -> bool {
        if !portal_whitelist::active()
            || portal_whitelist::allows_plugin(id)
            || portal_whitelist::allows_plugin(canonical_plugin_id(id))
        {
            return true;
        }
        self.inner.components.catalog().is_ok_and(|catalog| {
            catalog.iter().any(|installed| {
                installed.manifest.id == id || installed.manifest.id == canonical_plugin_id(id)
            })
        })
    }
    pub fn component_install(&self, request: InstallRequest) -> Result<Installed, WorkspaceError> {
        drop(self.lock()?);
        if !self.component_whitelist_allowed(&request.bundle.manifest.id) {
            return Err(LocalError::InvalidInput(format!(
                "component {} is not listed in the bundled plugin whitelist",
                request.bundle.manifest.id
            ))
            .into());
        }
        let installed = self
            .inner
            .components
            .install(request)
            .map_err(LocalError::InvalidInput)?;
        let descriptors = self
            .inner
            .components
            .rpidive_providers()
            .map_err(LocalError::Initialization)?;
        self.inner
            .rpidive
            .reload(&descriptors)
            .map_err(LocalError::Initialization)?;
        Ok(installed)
    }
    pub fn component_remove(&self, id: &str) -> Result<(), WorkspaceError> {
        drop(self.lock()?);
        self.inner
            .components
            .remove(id)
            .map_err(LocalError::InvalidInput)?;
        let descriptors = self
            .inner
            .components
            .rpidive_providers()
            .map_err(LocalError::Initialization)?;
        self.inner
            .rpidive
            .reload(&descriptors)
            .map_err(LocalError::Initialization)
            .map_err(Into::into)
    }
}
