//! The counters this server keeps, in the text format Prometheus scrapes.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::{Mutex, OnceLock};

pub const EVENTS_UNROUTABLE: &str = "ister_events_unroutable_total";
pub const EVENTS_DEAD_LETTERED: &str = "ister_events_dead_lettered_total";

const HELP: &[(&str, &str)] = &[
    (EVENTS_UNROUTABLE, "Messages returned by the broker because no queue was bound to the routing key"),
    (EVENTS_DEAD_LETTERED, "Messages republished to the dead-letter queue after exhausted retries"),
];

type Series = (String, Vec<(String, String)>);

fn counters() -> &'static Mutex<BTreeMap<Series, u64>> {
    static COUNTERS: OnceLock<Mutex<BTreeMap<Series, u64>>> = OnceLock::new();
    COUNTERS.get_or_init(Mutex::default)
}

pub fn increment(name: &str, labels: &[(&str, &str)]) {
    let labels = labels.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
    let mut counters = counters().lock().unwrap_or_else(|e| e.into_inner());
    *counters.entry((name.to_string(), labels)).or_insert(0) += 1;
}

pub fn value(name: &str, labels: &[(&str, &str)]) -> u64 {
    let labels: Vec<(String, String)> = labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let counters = counters().lock().unwrap_or_else(|e| e.into_inner());
    counters.get(&(name.to_string(), labels)).copied().unwrap_or(0)
}

/// Everything counted so far, in the Prometheus exposition format.
pub fn render() -> String {
    let counters = counters().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = String::new();
    let mut last_name = "";
    for ((name, labels), value) in counters.iter() {
        if name != last_name {
            if let Some((_, help)) = HELP.iter().find(|(known, _)| known == name) {
                let _ = writeln!(out, "# HELP {name} {help}");
            }
            let _ = writeln!(out, "# TYPE {name} counter");
            last_name = name;
        }
        out.push_str(name);
        if !labels.is_empty() {
            let rendered: Vec<String> = labels.iter().map(|(key, value)| format!("{key}=\"{}\"", escape(value))).collect();
            let _ = write!(out, "{{{}}}", rendered.join(","));
        }
        let _ = writeln!(out, " {value}");
    }
    out
}

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_are_rendered_per_label_set() {
        increment("test_things_total", &[("queue", "a\"b")]);
        increment("test_things_total", &[("queue", "a\"b")]);
        increment("test_things_total", &[("queue", "c")]);
        assert_eq!(value("test_things_total", &[("queue", "a\"b")]), 2);
        let text = render();
        assert!(text.contains("# TYPE test_things_total counter\n"));
        assert!(text.contains("test_things_total{queue=\"a\\\"b\"} 2\n"));
        assert!(text.contains("test_things_total{queue=\"c\"} 1\n"));
    }
}
