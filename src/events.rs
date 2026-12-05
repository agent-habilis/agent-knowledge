//! Test hook: with `AGENT_KNOWLEDGE_EVENTS=<file>` set, every sync event is appended to `<file>`
//! as one JSON object per line, so an e2e test can check protocol behavior and not only disk
//! state. Without it, `emit` does nothing.

use std::io::Write;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

const ENV: &str = "AGENT_KNOWLEDGE_EVENTS";

fn sink() -> &'static Option<Mutex<std::fs::File>> {
    static SINK: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let path = std::env::var_os(ENV)?;
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(Mutex::new(file))
    })
}

/// Append `{"ev": <ev>, "ts_ms": <now>, ...fields}` to the event file, if one is set.
pub fn emit(ev: &str, fields: Value) {
    let Some(file) = sink() else { return };
    let mut line = json!({ "ev": ev, "ts_ms": now_ms() });
    if let (Some(line), Value::Object(fields)) = (line.as_object_mut(), fields) {
        line.extend(fields);
    }
    if let Ok(mut file) = file.lock() {
        let _ = writeln!(file, "{line}");
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}
