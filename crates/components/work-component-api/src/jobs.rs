//! Wire names for project-bound local jobs. Keep the original panel grants distinct.
pub const PROJECT_FIELD: &str = "__workProject";
pub const COMPONENT_ID: &str = "rpi-jobs";

/// Separate local grant for project-bound panels. Takes `{cursor?: number}` and returns
/// `{projects: [{name, path, current}], nextCursor: number | null}`. Never switches projects.
/// Older nodes reject this capability independently of their existing job operations.
pub const LIST_PROJECTS: &str = "node.projects.list";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    ListProjects,
    List,
    Get,
    Save,
    Enable,
    Run,
    Cancel,
    Delete,
    Subscribe,
}

pub const OPERATIONS: &[(&str, Operation)] = &[
    (LIST_PROJECTS, Operation::ListProjects),
    ("node.jobs.list", Operation::List),
    ("node.jobs.get", Operation::Get),
    ("node.jobs.create", Operation::Save),
    ("node.jobs.update", Operation::Save),
    ("node.jobs.enable", Operation::Enable),
    ("node.jobs.run", Operation::Run),
    ("node.jobs.cancel", Operation::Cancel),
    ("node.jobs.delete", Operation::Delete),
    ("node.jobs.subscribe", Operation::Subscribe),
    // Published panels request these six names individually. No wildcard aliasing.
    ("node.scheduler.list", Operation::List),
    ("node.scheduler.get", Operation::Get),
    ("node.scheduler.save", Operation::Save),
    ("node.scheduler.setEnabled", Operation::Enable),
    ("node.scheduler.run", Operation::Run),
    ("node.scheduler.delete", Operation::Delete),
];

impl Operation {
    pub fn parse(name: &str) -> Option<Self> {
        OPERATIONS
            .iter()
            .find_map(|&(key, op)| (name == key).then_some(op))
    }
}
