//! The output of the invented programs.

use std::{collections::HashMap, sync::Arc};

use jiff::{SignedDuration, Timestamp};
use wheelhouse_core::{LogLine, LogQuery, LogSource, Object};

/// The output of the program `api` before its end. The numbers are the seconds
/// before the last line.
const CRASH: &[(i64, &str)] = &[
    (
        9,
        r#"{"level":"info","msg":"starting api","version":"2.8.0","commit":"5c1e0a7"}"#,
    ),
    (
        8,
        r#"{"level":"info","msg":"reading settings","path":"/etc/settings"}"#,
    ),
    (
        8,
        r#"{"level":"warn","msg":"features.yaml has an unknown key","key":"wishlist"}"#,
    ),
    (
        6,
        r#"{"level":"info","msg":"connecting to the database","host":"orders-db","port":5432}"#,
    ),
    (
        4,
        r#"{"level":"warn","msg":"the database did not answer","attempt":1,"error":"dial tcp 10.96.9.182:5432: connect: connection refused"}"#,
    ),
    (
        2,
        r#"{"level":"warn","msg":"the database did not answer","attempt":2,"error":"dial tcp 10.96.9.182:5432: connect: connection refused"}"#,
    ),
    (
        0,
        r#"{"level":"error","msg":"cannot start","error":"dial tcp 10.96.9.182:5432: connect: connection refused","context":{"attempts":2,"timeout_ms":1500}}"#,
    ),
];

const PATHS: [(&str, u16, u16); 9] = [
    ("GET /", 200, 12),
    ("GET /assets/app.css", 304, 1),
    ("GET /products?category=lamps", 200, 38),
    ("POST /cart/items", 201, 24),
    ("GET /products/4812", 200, 17),
    ("GET /healthz", 200, 0),
    ("GET /cart", 200, 9),
    ("GET /products/9913", 404, 6),
    ("GET /search?q=desk%20lamp", 502, 1_504),
];

/// Returns the merged output of pods.
pub fn lines(pods: &[&Object], query: &LogQuery) -> Vec<LogLine> {
    let now = Timestamp::now();
    let mut lines = Vec::new();
    for (index, pod) in pods.iter().enumerate() {
        let container = pod.json()["spec"]["containers"][0]["name"].clone();
        let source = Arc::new(LogSource {
            pod: pod.name().to_owned(),
            container: container.as_str().unwrap_or_default().to_owned(),
        });
        let mut add = |age: SignedDuration, text: String| {
            lines.push(LogLine {
                source: source.clone(),
                time: Some(now - age),
                text,
            });
        };
        if source.container == "api" {
            for &(age, text) in CRASH {
                let age = age + 190 + index as i64 * 40;
                add(SignedDuration::from_secs(age), text.to_owned());
            }
            continue;
        }
        for step in 0..60_usize {
            let (request, status, duration) = PATHS[(step * 5 + index * 2) % PATHS.len()];
            let color = match status {
                200..400 => 32,
                400..500 => 33,
                _ => 31,
            };
            let age = (60 - step) as i64 * 1_700 + index as i64 * 310;
            add(
                SignedDuration::from_millis(age),
                format!(
                    "\u{1b}[2m[{}]\u{1b}[0m {request} \u{1b}[{color}m{status}\u{1b}[0m {duration} ms",
                    source.container
                ),
            );
        }
    }
    lines.sort_by_key(|line| line.time);
    if let Some(since) = query.since {
        lines.retain(|line| line.time >= Some(since));
    }
    if let Some(tail) = query.tail {
        // The limit applies to each container.
        let mut left: HashMap<Arc<LogSource>, usize> = HashMap::new();
        for line in &lines {
            *left.entry(line.source.clone()).or_default() += 1;
        }
        lines.retain(|line| {
            let left = left.entry(line.source.clone()).or_default();
            *left -= 1;
            *left < tail as usize
        });
    }
    lines
}
