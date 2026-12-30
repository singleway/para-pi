//! Only numeric summaries leave the local control plane. Never invoke tools.
use super::{Duration, JoinHandle, Node, Value, json};
use work_core::api::SessionToolRequest;

// Match the session tool catalog's request limit and bound a panel read.
const PAGE: usize = 32;
const MAX_TOOLS: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(3);

fn measure(catalog: &Value, names: &[String]) -> Option<u64> {
    if catalog["supported"] != true || catalog["truncated"] == true {
        return None;
    }
    let definitions = catalog["tools"].as_array()?;
    if definitions.len() != names.len() {
        return None;
    }
    let mut total = 0;
    for name in names {
        let item = definitions
            .iter()
            .find(|d| d["name"].as_str() == Some(name))?;
        let description = item["description"].as_str()?;
        let parameters = item["parameters"].as_object()?;
        let schema =
            json!({"name":name,"description":description,"parameters":parameters}).to_string();
        total += schema
            .chars()
            .map(|c| if c.is_ascii() { 1u64 } else { 4 })
            .sum::<u64>()
            .div_ceil(4);
    }
    Some(total)
}

impl Node {
    pub(crate) fn plugin_tool_definition_usage(
        &self,
        project: String,
        session: String,
        mut names: Vec<String>,
    ) -> JoinHandle<Result<Value, String>> {
        let client = self.resource_client();
        self.runtime.spawn(async move {
            names.sort_unstable();
            names.dedup();
            let count = (!names.is_empty()).then_some(names.len());
            let estimate = tokio::time::timeout(TIMEOUT, async {
                if names.is_empty() || names.len() > MAX_TOOLS {
                    return None;
                }
                let mut generation = None;
                let mut total = 0;
                for batch in names.chunks(PAGE) {
                    let page = client
                        .session_tool(
                            &project,
                            &session,
                            SessionToolRequest::List {
                                names: batch.to_vec(),
                            },
                        )
                        .await
                        .ok()?;
                    let id = page["generation"].as_str()?;
                    if generation.get_or_insert_with(|| id.to_owned()) != id {
                        return None;
                    }
                    total += measure(&page, batch)?;
                }
                Some(total)
            })
            .await
            .ok()
            .flatten();
            Ok(json!({"sessionId":session,"count":count,"estimatedTokens":estimate}))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn estimates_only_complete_matching_catalogs() {
        let mut page = json!({"supported":true,"tools":[{"name":"abc","description":"demo","parameters":{"type":"object"}}]});
        let names = ["abc".to_owned()];
        assert!(measure(&page, &names).unwrap() > 0);
        assert_eq!(measure(&page, &["other".to_owned()]), None);
        page["truncated"] = json!(true);
        assert_eq!(measure(&page, &names), None);
        assert_eq!(measure(&json!({"supported":false}), &names), None);
    }
}
