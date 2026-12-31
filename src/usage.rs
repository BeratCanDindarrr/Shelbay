use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

type Tokens = [u64; 4];
// Retain token counters, never the raw provider logs. Rebuild totals from files
// still present so deletions and the moving one-day window cannot leave stale costs.
struct Cached {
    modified: SystemTime,
    bytes: u64,
    data: Summary,
}
type Logs = HashMap<(PathBuf, bool), Cached>;
static CACHE: Mutex<Vec<(String, Logs)>> = Mutex::new(Vec::new());
#[derive(Default)]
struct Refresh {
    previous: Logs,
    current: Logs,
    hits: usize,
}
#[derive(Default)]
struct Summary {
    counts: BTreeMap<(String, String), Tokens>,
    messages: HashMap<String, ((String, String), Tokens)>,
    skipped: usize,
}
fn normalized(s: &str) -> String {
    s.trim_start_matches(r"\\?\")
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}
fn same(v: &Value, dir: &str) -> bool {
    v.as_str().is_some_and(|cwd| normalized(cwd) == dir)
}
fn number(v: &Value, name: &str) -> u64 {
    v[name].as_u64().unwrap_or(0)
}
fn key(event: &Value, provider: &str, model: &str) -> Option<(String, String)> {
    let day = event["timestamp"].as_str()?.get(..10)?;
    Some((day.into(), format!("{provider} / {model}")))
}
impl Summary {
    fn add(&mut self, k: (String, String), values: Tokens) {
        for (n, x) in self.counts.entry(k).or_default().iter_mut().zip(values) {
            *n = n.saturating_add(x);
        }
    }

    fn scan(&mut self, mut reader: impl BufRead, dir: &str, codex: bool) -> io::Result<()> {
        let mut model = String::from("?");
        let mut last = [0; 4];
        let mut first = true;
        let mut history = 0;
        let mut matches = false;
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            const MAX_LINE: u64 = 8 * 1024 * 1024;
            let len = reader
                .by_ref()
                .take(MAX_LINE)
                .read_until(b'\n', &mut bytes)?;
            if len == 0 {
                break;
            }
            if len as u64 == MAX_LINE && !bytes.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
                self.skipped += 1;
                continue;
            }
            let Ok(line) = std::str::from_utf8(&bytes) else {
                self.skipped += 1;
                continue;
            };

            if codex {
                let prefix = &line[..line.floor_char_boundary(256.min(line.len()))];
                if !["session_meta", "turn_context", "token_count"]
                    .iter()
                    .any(|t| prefix.contains(t))
                {
                    continue;
                }
            } else if !line.contains("\"usage\"") {
                continue;
            }
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                self.skipped += 1;
                continue;
            };
            if !codex {
                if event["type"] != "assistant" || !same(&event["cwd"], dir) {
                    continue;
                }
                let msg = &event["message"];
                let u = &msg["usage"];
                let Some(id) = msg["id"].as_str() else {
                    continue;
                };
                if !u.is_object() {
                    continue;
                }
                let Some(k) = key(&event, "Claude", msg["model"].as_str().unwrap_or("?")) else {
                    continue;
                };
                // One streamed Claude response can occur on several lines.
                self.messages.insert(
                    id.into(),
                    (
                        k,
                        [
                            number(u, "input_tokens"),
                            number(u, "cache_read_input_tokens"),
                            number(u, "cache_creation_input_tokens"),
                            number(u, "output_tokens"),
                        ],
                    ),
                );
                continue;
            }
            let p = &event["payload"];
            if event["type"] == "session_meta" && first {
                first = false;
                matches = same(&p["cwd"], dir);
                history = number(p, "subagent_history_start_ordinal");
                if !matches {
                    return Ok(());
                }
            }
            if number(&event, "ordinal") < history {
                continue;
            }
            if event["type"] == "turn_context" {
                if p["cwd"].is_string() {
                    matches = same(&p["cwd"], dir)
                }
                model = p["model"].as_str().unwrap_or("?").to_owned();
            }
            if event["type"] != "event_msg" || p["type"] != "token_count" {
                continue;
            }
            let u = &p["info"]["total_token_usage"];
            if !u.is_object() {
                continue;
            }
            let total = [
                number(u, "input_tokens"),
                number(u, "cached_input_tokens"),
                number(u, "cache_write_input_tokens"),
                number(u, "output_tokens"),
            ];
            if total[0] < last[0] || total[3] < last[3] {
                last = [0; 4]
            }
            let mut delta: Tokens = std::array::from_fn(|i| total[i].saturating_sub(last[i]));
            last = total;
            // Codex reports cache reads within input and reasoning within output.
            delta[0] = delta[0].saturating_sub(delta[1]).saturating_sub(delta[2]);
            if matches
                && delta != [0; 4]
                && let Some(k) = key(&event, "Codex", &model)
            {
                self.add(k, delta)
            }
        }
        Ok(())
    }

    fn visit(&mut self, root: &Path, dir: &str, codex: bool, depth: u8, cache: &mut Refresh) {
        let entries = match fs::read_dir(root) {
            Ok(x) => x,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.skipped += 1
                }
                return;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                self.skipped += 1;
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                self.skipped += 1;
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && depth > 0 {
                self.visit(&path, dir, codex, depth - 1, cache);
                continue;
            }
            if !kind.is_file() || path.extension().is_none_or(|ext| ext != "jsonl") {
                continue;
            }
            let Ok((modified, bytes)) = entry.metadata().and_then(|m| Ok((m.modified()?, m.len())))
            else {
                self.skipped += 1;
                continue;
            };
            if modified.elapsed().unwrap_or_default() > Duration::from_secs(86400) {
                continue;
            }
            let key = (path, codex);
            let file = if let Some(prior) = cache
                .previous
                .remove(&key)
                .filter(|p| p.modified == modified && p.bytes == bytes)
            {
                cache.hits += 1;
                prior
            } else {
                let mut data = Summary::default();
                if fs::File::open(&key.0)
                    .and_then(|f| data.scan(BufReader::new(f), dir, codex))
                    .is_err()
                {
                    self.skipped += 1;
                    continue;
                }
                Cached {
                    modified,
                    bytes,
                    data,
                }
            };
            for (k, tokens) in &file.data.counts {
                self.add(k.clone(), *tokens);
            }
            self.messages.extend(
                file.data
                    .messages
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            self.skipped += file.data.skipped;
            cache.current.insert(key, file);
        }
    }
    fn finish(mut self) -> Value {
        for (_, (k, tokens)) in std::mem::take(&mut self.messages) {
            self.add(k, tokens)
        }
        let rows: Vec<_> = self
            .counts
            .into_iter()
            .map(|((day, model), tokens)| json!({"day":day,"model":model,"tokens":tokens}))
            .collect();
        json!({"rows":rows,"skipped":self.skipped})
    }
}
pub fn usage(project: &Path) -> Result<Value, String> {
    let home = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .ok_or("Kullanıcı dizini bulunamadı")?;
    let home = Path::new(&home);
    let dir = normalized(&project.to_string_lossy());
    let mut projects = CACHE.lock().map_err(|_| "Kullanım önbelleği okunamadı")?;
    let mut cache = Refresh::default();
    if let Some(i) = projects.iter().position(|(name, _)| name == &dir) {
        cache.previous = projects.remove(i).1;
    }
    let mut summary = Summary::default();
    for (var, default, folder, codex) in [
        ("CODEX_HOME", ".codex", "sessions", true),
        ("CLAUDE_CONFIG_DIR", ".claude", "projects", false),
    ] {
        let base = env::var_os(var)
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(default));
        summary.visit(&base.join(folder), &dir, codex, 5, &mut cache);
    }
    let mut result = summary.finish();
    result["cache_hits"] = json!(cache.hits);
    result["scanned"] = json!(cache.current.len() - cache.hits);
    if projects.len() == 2 {
        projects.remove(0);
    }
    projects.push((dir, cache.current));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_and_deletions_invalidate_cached_log_counts() {
        let root = std::env::temp_dir().join(format!("nt-log-cache-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let line = r#"{"type":"assistant","timestamp":"2026-12-01","cwd":"c:/dev","message":{"id":"abc","model":"M","usage":{"input_tokens":10}}}"#;
        let file = root.join("a.jsonl");
        let copy = root.join("b.jsonl");
        fs::write(&file, line).unwrap();
        fs::write(&copy, line).unwrap();
        let mut logs = Logs::new();
        let mut refresh = || {
            let mut cache = Refresh {
                previous: std::mem::take(&mut logs),
                ..Default::default()
            };
            let mut summary = Summary::default();
            summary.visit(&root, "c:/dev", false, 1, &mut cache);
            logs = cache.current;
            (
                summary.finish()["rows"][0]["tokens"][0].as_u64(),
                cache.hits,
            )
        };
        assert_eq!(refresh(), (Some(10), 0));
        assert_eq!(refresh(), (Some(10), 2));
        fs::write(&file, line.replace("abc", "other")).unwrap();
        assert_eq!(refresh(), (Some(20), 1));
        fs::remove_file(&file).unwrap();
        assert_eq!(refresh(), (Some(10), 1));
        fs::remove_file(&copy).unwrap();
        assert_eq!(refresh(), (None, 0));
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn isolates_projects_and_deduplicates_cumulative_and_streamed_counts() {
        let mut report = Summary::default();
        let codex = r#"{"type":"session_meta","payload":{"cwd":"C:\\Dev","subagent_history_start_ordinal":3}}
{"type":"event_msg","ordinal":1,"timestamp":"2026-12-01","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":50}}}}
{"type":"turn_context","ordinal":3,"payload":{"model":"M"}}
{"timestamp":"2026-12-01","ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"cached_input_tokens":2,"output_tokens":4}}}}
{"timestamp":"2026-12-01","ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"cached_input_tokens":2,"output_tokens":4}}}}"#;
        let line = r#"{"type":"assistant","timestamp":"2026-12-01","cwd":"c:/dev","message":{"id":"abc","model":"M","usage":{"input_tokens":10,"cache_read_input_tokens":3,"cache_creation_input_tokens":1,"output_tokens":5}}}"#;
        report.scan(codex.as_bytes(), "c:/dev", true).unwrap();
        report.scan(codex.as_bytes(), "c:/other", true).unwrap();
        for dir in ["c:/dev", "c:/dev", "c:/other"] {
            report.scan(line.as_bytes(), dir, false).unwrap()
        }
        let out = report.finish();
        assert_eq!(out["rows"][0]["tokens"], json!([10, 3, 1, 5]));
        assert_eq!(out["rows"][1]["tokens"], json!([8, 2, 0, 4]));
    }
}
