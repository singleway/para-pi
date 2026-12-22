//! Trusted Rust extension. Each registration owns its callbacks.
#[path = "../../../crates/foundation/work-plugin-api/sdk/native_agent.rs"]
mod native_agent;
#[path = "../../../crates/foundation/work-plugin-api/sdk/native_hooks.rs"]
mod native_hooks;
use native_agent::{Agent, Event};
use native_hooks::Hooks;
use serde_json::{json, Value};

struct Review;
impl Agent for Review {
    fn observe(&self, event: Event) {
        if std::env::var_os("PARAPI_EXAMPLE_TRACE").is_some() {
            eprintln!("review: {event:?}");
        }
    }
    fn approve(&self, name: &str, input: &Value) -> bool {
        name != "read" || input["path"] != "blocked.txt"
    }
}
rpi_plugin_sdk::string_handler! {
    fn prompt(raw,out,_data) {
        let Ok(event)=serde_json::from_str::<Value>(raw) else {return 1;};
        let Some(text)=event["systemPrompt"].as_str() else {return 1;};
        i32::from(!out.write(json!({"systemPrompt":format!("{text}\nUse short paragraphs.")}).to_string()))
    }
}
rpi_plugin_sdk::string_handler! {
    fn result(raw,out,_data) {
        let Ok(event)=serde_json::from_str::<Value>(raw) else {return 1;};
        if event["toolName"]!="read" || event["isError"]!=false {return 0;}
        let mut content=event["content"].clone();
        let Some(parts)=content.as_array_mut() else {return 1;};
        parts.push(json!({"type":"text","text":"[read reviewed]"}));
        i32::from(!out.write(json!({"content":content}).to_string()))
    }
}
rpi_plugin_sdk::export_shared_plugin!(|api| {
    let status = Hooks {
        priority: 50,
        events: &[],
        prompt: Some(prompt),
        result: Some(result),
    }
    .register(api);
    if status != 0 {
        return status;
    }
    native_agent::register(api, Review)
});
