//! Remote and native-facing Tool Program queries.
use crate::{ClientError, WorkClient};
use work_core::api::{
    TOOL_PROGRAM_DEFAULT_BODY_BYTES, TOOL_PROGRAM_DEFAULT_BODY_LIMIT,
    TOOL_PROGRAM_DEFAULT_CHILD_LIMIT, TOOL_PROGRAM_DEFAULT_DIRECTION,
    TOOL_PROGRAM_DEFAULT_PAGE_BYTES, TOOL_PROGRAM_SNAPSHOT_PAGE_BYTES, ToolProgramBodyQuery,
    ToolProgramBodyResponse, ToolProgramChildPage, ToolProgramChildrenQuery, ToolProgramPhasePage,
    ToolProgramPhasesQuery, ToolProgramSnapshot, ToolProgramSnapshotRequest,
};

fn children_query(query: ToolProgramChildrenQuery) -> ToolProgramChildrenQuery {
    ToolProgramChildrenQuery {
        direction: if query.direction.is_empty() {
            TOOL_PROGRAM_DEFAULT_DIRECTION.into()
        } else {
            query.direction
        },
        limit: if query.limit == 0 {
            TOOL_PROGRAM_DEFAULT_CHILD_LIMIT
        } else {
            query.limit
        },
        max_bytes: if query.max_bytes == 0 {
            TOOL_PROGRAM_DEFAULT_PAGE_BYTES
        } else {
            query.max_bytes
        },
        ..query
    }
}

pub(crate) fn default_snapshot_request() -> ToolProgramSnapshotRequest {
    ToolProgramSnapshotRequest {
        children: children_query(ToolProgramChildrenQuery {
            max_bytes: TOOL_PROGRAM_SNAPSHOT_PAGE_BYTES,
            ..Default::default()
        }),
        phase_limit: TOOL_PROGRAM_DEFAULT_CHILD_LIMIT,
    }
}

impl WorkClient {
    pub async fn tool_program_children(
        &self,
        session_id: &str,
        query: ToolProgramChildrenQuery,
    ) -> Result<ToolProgramChildPage, ClientError> {
        self.post_url(
            self.session_url(session_id, &["tool-program", "children", "query"])?,
            serde_json::to_value(children_query(query))?,
        )
        .await
    }

    pub async fn tool_program_phases(
        &self,
        session_id: &str,
        query: ToolProgramPhasesQuery,
    ) -> Result<ToolProgramPhasePage, ClientError> {
        self.post_url(
            self.session_url(session_id, &["tool-program", "phases", "query"])?,
            serde_json::to_value(ToolProgramPhasesQuery {
                children: children_query(query.children),
                ..query
            })?,
        )
        .await
    }

    pub async fn tool_program_body(
        &self,
        session_id: &str,
        query: ToolProgramBodyQuery,
    ) -> Result<ToolProgramBodyResponse, ClientError> {
        let query = ToolProgramBodyQuery {
            limit: if query.limit == 0 {
                TOOL_PROGRAM_DEFAULT_BODY_LIMIT
            } else {
                query.limit
            },
            max_bytes: if query.max_bytes == 0 {
                TOOL_PROGRAM_DEFAULT_BODY_BYTES
            } else {
                query.max_bytes
            },
            ..query
        };
        self.post_url(
            self.session_url(session_id, &["tool-program", "body", "query"])?,
            serde_json::to_value(query)?,
        )
        .await
    }

    pub async fn tool_program_snapshot(
        &self,
        session_id: &str,
    ) -> Result<ToolProgramSnapshot, ClientError> {
        let request = default_snapshot_request();
        self.post_url(
            self.session_url(session_id, &["tool-program", "snapshot"])?,
            serde_json::to_value(request)?,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_defaults_match_web_bounded_windows() {
        let query = children_query(ToolProgramChildrenQuery::default());
        assert_eq!(query.direction, TOOL_PROGRAM_DEFAULT_DIRECTION);
        assert_eq!(query.limit, TOOL_PROGRAM_DEFAULT_CHILD_LIMIT);
        assert_eq!(query.max_bytes, TOOL_PROGRAM_DEFAULT_PAGE_BYTES);
    }

    #[test]
    fn snapshot_defaults_use_the_shared_bounded_policy() {
        let request = default_snapshot_request();
        assert_eq!(request.children.direction, TOOL_PROGRAM_DEFAULT_DIRECTION);
        assert_eq!(request.children.limit, TOOL_PROGRAM_DEFAULT_CHILD_LIMIT);
        assert_eq!(request.children.max_bytes, TOOL_PROGRAM_SNAPSHOT_PAGE_BYTES);
        assert_eq!(request.phase_limit, TOOL_PROGRAM_DEFAULT_CHILD_LIMIT);
    }
}
