//! Persist the last desktop panic so the next launch can show it to the user.
use serde_json::json;
use std::{
    backtrace::Backtrace,
    fs,
    panic::{self, PanicHookInfo},
    path::PathBuf,
    sync::Once,
    time::{SystemTime, UNIX_EPOCH},
};

const DIRECTORY: &str = "crash-reports";
const PENDING: &str = "pending.log";
const MAX_REPORT: usize = 24 * 1024;
const ISSUE_URL: &str = "https://github.com/singleway/para-pi/issues/new";
static INSTALL: Once = Once::new();

fn path() -> Option<PathBuf> {
    work_client::native_config_directory().map(|root| root.join(DIRECTORY).join(PENDING))
}

fn truncate(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let end = text
        .char_indices()
        .take_while(|(index, _)| *index <= max_bytes)
        .map(|(index, _)| index)
        .last()
        .unwrap_or(0);
    format!("{}\n[report truncated]", &text[..end])
}

fn trim_report(report: String) -> String {
    truncate(&report, MAX_REPORT)
}

fn panic_text(info: &PanicHookInfo<'_>) -> String {
    info.payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
        .to_owned()
}

fn write_pending(info: &PanicHookInfo<'_>) {
    let Some(path) = path() else {
        return;
    };
    let location = info.location().map(|location| {
        format!(
            "{}:{}:{}",
            location.file(),
            location.line(),
            location.column()
        )
    });
    let report = json!({
        "schema": 1,
        "version": env!("CARGO_PKG_VERSION"),
        "timestamp": SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        "platform": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "thread": std::thread::current().name(),
        "panic": panic_text(info),
        "location": location,
        "backtrace": Backtrace::force_capture().to_string(),
    })
    .to_string();
    let report = trim_report(report);
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let temporary = parent.join(format!("{PENDING}.{}", std::process::id()));
    if fs::write(&temporary, report).is_ok() {
        let _ = fs::rename(temporary, path);
    }
}

/// Install once before starting the desktop application. The previous hook still
/// runs so stderr and platform panic diagnostics keep their normal behavior.
pub(crate) fn install() {
    INSTALL.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            write_pending(info);
            previous(info);
        }));
    });
}

pub(crate) fn pending() -> Option<String> {
    let path = path()?;
    let report = fs::read_to_string(path).ok()?;
    (!report.trim().is_empty()).then_some(report)
}

pub(crate) fn clear_pending() {
    if let Some(path) = path() {
        let _ = fs::remove_file(path);
    }
}

fn percent_encode(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

pub(crate) fn feedback_url(report: &str) -> String {
    let title = format!("ParaPi crash report v{}", env!("CARGO_PKG_VERSION"));
    let excerpt = truncate(report, 6 * 1024);
    let body = format!(
        "ParaPi crashed. Please remove any sensitive information before submitting this issue. The full report remains in the local crash log.\n\n```text\n{excerpt}\n```"
    );
    format!(
        "{ISSUE_URL}?title={}&body={}",
        percent_encode(&title),
        percent_encode(&body)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_url_encodes_the_report_without_plain_newlines() {
        let url = feedback_url("panic: hello\npath=/private/example");
        assert!(url.starts_with(ISSUE_URL));
        assert!(url.contains("%0A"));
        assert!(!url.contains('\n'));
        assert!(!url.contains("/private/example"));
    }

    #[test]
    fn report_is_bounded_at_a_utf8_boundary() {
        let report = truncate(&"流".repeat(MAX_REPORT), MAX_REPORT);
        assert!(report.len() <= MAX_REPORT + 32);
        assert!(report.is_char_boundary(report.len()));
        assert!(report.ends_with("[report truncated]"));
    }

    #[test]
    fn pending_path_stays_under_the_work_config_directory() {
        let path = path().unwrap_or_else(|| PathBuf::from("config").join(DIRECTORY).join(PENDING));
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some(PENDING)
        );
        assert_eq!(
            path.parent()
                .and_then(|parent| parent.file_name())
                .and_then(|name| name.to_str()),
            Some(DIRECTORY)
        );
    }
}
