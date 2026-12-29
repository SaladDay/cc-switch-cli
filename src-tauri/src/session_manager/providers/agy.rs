//! Read Antigravity CLI/Desktop/IDE/ACP transcripts (`transcript_full.jsonl`).

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::session_manager::cache::{self, FileScanTarget};
use crate::session_manager::scan_cache_store::ScanCacheStore;
use crate::session_manager::{
    SearchSnippet, SessionMessage, SessionMessageBatch, SessionMessageBatchBuilder, SessionMeta,
    SessionSearchHit,
};

use super::utils::{
    build_snippet_cancellable, file_modified_ms, parse_timestamp_to_ms, truncate_summary,
    TITLE_MAX_CHARS,
};

const PROVIDER_ID: &str = "agy";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ResumeMode {
    Default,
    CustomRoot(PathBuf),
    PrivateProfile(PathBuf),
    Unsupported,
}

impl ResumeMode {
    fn command(&self, conversation_id: &str) -> Option<String> {
        match self {
            Self::Default => Some(crate::agy_config::resume_command(None, conversation_id)),
            Self::CustomRoot(dir) | Self::PrivateProfile(dir) => Some(
                crate::agy_config::resume_command(Some(dir.as_path()), conversation_id),
            ),
            Self::Unsupported => None,
        }
    }

    fn is_deletable(&self) -> bool {
        !matches!(self, Self::Unsupported)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionSource {
    root: PathBuf,
    resume: ResumeMode,
}

/// Returns all Antigravity `brain` roots in priority order.
pub fn session_roots() -> Vec<PathBuf> {
    session_sources()
        .into_iter()
        .map(|source| source.root)
        .collect()
}

fn sorted_subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs
}

fn session_sources() -> Vec<SessionSource> {
    session_sources_for(
        crate::agy_config::agy_dir(),
        crate::agy_config::override_root_dir(),
        &crate::agy_config::key_profiles_root(),
    )
}

fn session_sources_for(
    cli: PathBuf,
    override_root: Option<PathBuf>,
    key_profiles_root: &Path,
) -> Vec<SessionSource> {
    let desktop = cli.with_file_name("antigravity");
    let ide = cli.with_file_name("antigravity-ide");
    let acp = cli.with_file_name("antigravity-acp");
    let cli_resume = match override_root {
        Some(root) => ResumeMode::CustomRoot(root),
        None => ResumeMode::Default,
    };
    let mut sources = vec![
        SessionSource {
            root: cli.join("brain"),
            resume: cli_resume,
        },
        SessionSource {
            root: desktop.join("brain"),
            resume: ResumeMode::Unsupported,
        },
        SessionSource {
            root: ide.join("brain"),
            resume: ResumeMode::Unsupported,
        },
        SessionSource {
            root: acp.join("brain"),
            resume: ResumeMode::Unsupported,
        },
    ];
    for dir in sorted_subdirs(key_profiles_root) {
        sources.push(SessionSource {
            root: dir.join("antigravity-cli").join("brain"),
            resume: ResumeMode::PrivateProfile(dir),
        });
    }
    sources
}

pub(crate) fn valid_session_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn valid_transcript(root: &Path, canonical_root: Option<&Path>, id: &str) -> Option<PathBuf> {
    let path = root
        .join(id)
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl");
    if !path.is_file() {
        return None;
    }
    let canonical_root = canonical_root?;
    let canonical_path = path.canonicalize().ok()?;
    canonical_path.starts_with(canonical_root).then_some(path)
}

fn transcript_files_in_root(root: &Path, canonical_root: Option<&Path>) -> Vec<(String, PathBuf)> {
    let mut items: Vec<(String, PathBuf)> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| {
            let id = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|id| valid_session_id(id))?;
            Some((id.clone(), valid_transcript(root, canonical_root, &id)?))
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items
}

/// Every readable `transcript_full.jsonl` across configured Antigravity brain roots, deduplicated
/// by session id in priority order.
pub(crate) fn transcript_files() -> Vec<(String, PathBuf)> {
    transcript_files_in_roots(&session_roots())
}

pub(crate) fn transcript_files_in_roots(roots: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for root in roots {
        let canonical_root = root.canonicalize().ok();
        for (id, path) in transcript_files_in_root(root, canonical_root.as_deref()) {
            if seen.insert(id.clone()) {
                files.push((id, path));
            }
        }
    }
    files
}

/// Parse `transcript_full.jsonl`, keeping the latest rewritten JSON row per `step_index` in order.
pub(crate) fn records(path: &Path) -> Result<Vec<Value>, String> {
    records_cancellable(path, &|| false)
}

fn records_cancellable(
    path: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<Value>, String> {
    let file = File::open(path).map_err(|e| format!("Cannot read Antigravity transcript: {e}"))?;
    let mut reader = BufReader::new(file);
    let mut steps: BTreeMap<u64, Value> = BTreeMap::new();
    let mut unindexed: Vec<Value> = Vec::new();
    let mut line = String::new();
    loop {
        if is_cancelled() {
            return Err("Antigravity transcript read cancelled".to_string());
        }
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("Cannot read Antigravity transcript: {e}"))?;
        if read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(index) = value["step_index"].as_u64() {
            steps.insert(index, value);
        } else {
            unindexed.push(value);
        }
    }
    let mut rows: Vec<Value> = steps.into_values().collect();
    rows.extend(unindexed);
    Ok(rows)
}

pub(crate) fn timestamp(value: &Value) -> Option<i64> {
    value
        .get("created_at")
        .and_then(parse_timestamp_to_ms)
        .or_else(|| value.get("timestamp").and_then(parse_timestamp_to_ms))
}

/// Strip Antigravity's `<USER_REQUEST>` (and optional `<t3_code_instructions><user_request>`) wrappers.
pub(crate) fn user_request(content: &str) -> &str {
    let extracted = content
        .split_once("<USER_REQUEST>")
        .and_then(|(_, rest)| rest.split_once("</USER_REQUEST>"))
        .map(|(inner, _)| inner.trim());
    let candidate = extracted.unwrap_or_else(|| content.trim());
    if candidate.starts_with("<t3_code_instructions>") {
        if let Some((_, after_instructions)) = candidate.split_once("</t3_code_instructions>") {
            if let Some((_, after_open)) = after_instructions.split_once("<user_request>") {
                if let Some((prompt, _)) = after_open.split_once("</user_request>") {
                    return prompt.trim();
                }
            }
        }
        if candidate == "<t3_code_instructions>" {
            return "";
        }
    }
    extracted.unwrap_or(content.trim())
}

/// Extract model name from `USER_INPUT` lines like
/// ``The user changed setting `Model Selection` from None to Gemini 3.8 Flash (High).``.
pub(crate) fn model_from_settings_change(content: &str) -> Option<String> {
    let start = content.find("Model Selection")?;
    let rest = &content[start..];
    let to = rest.find(" to ")? + 4;
    let tail = &rest[to..];
    // Model names can contain dots (e.g. Gemini 3.8); stop on `. ` or newline or backtick.
    let end = tail
        .find(". ")
        .or_else(|| tail.find('\n'))
        .or_else(|| tail.find('`'))
        .unwrap_or(tail.len());
    let model = tail[..end].trim().trim_matches('.').trim();
    if model.is_empty() || model.eq_ignore_ascii_case("none") {
        None
    } else {
        Some(model.to_string())
    }
}

fn is_settings_change_only(raw: &str) -> bool {
    let trimmed = raw.trim();
    (trimmed.starts_with("<USER_SETTINGS_CHANGE>") && trimmed.ends_with("</USER_SETTINGS_CHANGE>"))
        || (!trimmed.contains("<USER_REQUEST>") && trimmed.contains("changed setting `"))
}

fn planner_response_text(value: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(content) = value["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(content.to_string());
    }
    if let Some(calls) = value["tool_calls"].as_array() {
        for call in calls {
            let name = call["name"]
                .as_str()
                .or_else(|| call.pointer("/function/name").and_then(Value::as_str));
            if let Some(name) = name.filter(|s| !s.is_empty()) {
                parts.push(format!("[Tool: {name}]"));
            }
        }
    }
    if parts.is_empty() {
        if let Some(thinking) = value["thinking"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(thinking.to_string());
        } else if let Some(err) = value["error"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(err.to_string());
        }
    }
    parts.join("\n")
}

fn content_text(value: &Value) -> String {
    match &value["content"] {
        Value::String(text) => text.clone(),
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("text").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(crate) fn parse_transcript_value(value: &Value) -> Option<SessionMessage> {
    let ts = timestamp(value);
    let step_type = value["type"].as_str();
    match step_type {
        Some("USER_INPUT") => {
            let raw = value["content"].as_str().unwrap_or_default();
            if is_settings_change_only(raw) {
                return None;
            }
            let text = user_request(raw).trim();
            if text.is_empty() {
                return None;
            }
            Some(SessionMessage {
                role: "user".to_string(),
                content: text.to_string(),
                ts,
            })
        }
        Some("PLANNER_RESPONSE") => {
            if let Some(status) = value["status"].as_str() {
                if matches!(status, "RUNNING" | "PENDING" | "WAITING") {
                    return None;
                }
            }
            let text = planner_response_text(value);
            if text.trim().is_empty() {
                return None;
            }
            Some(SessionMessage {
                role: "assistant".to_string(),
                content: text,
                ts,
            })
        }
        Some("ERROR_MESSAGE") => {
            let text = value["error"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    value["content"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })?;
            Some(SessionMessage {
                role: "system".to_string(),
                content: text.to_string(),
                ts,
            })
        }
        Some("GENERIC") => {
            let text = content_text(value);
            if text.trim().is_empty() {
                return None;
            }
            Some(SessionMessage {
                role: "tool".to_string(),
                content: text.trim().to_string(),
                ts,
            })
        }
        _ => None,
    }
}

pub(crate) fn parse_transcript_line(line: &str) -> Option<SessionMessage> {
    let value: Value = serde_json::from_str(line).ok()?;
    parse_transcript_value(&value)
}

#[derive(Default)]
struct SummaryEntry {
    title: Option<String>,
    summary: Option<String>,
    project_dir: Option<String>,
    last_active_at: Option<i64>,
}

fn read_summary_entry(transcript_path: &Path, session_id: &str) -> Option<SummaryEntry> {
    let base = transcript_path
        .parent()? // logs
        .parent()? // .system_generated
        .parent()? // <session_id>
        .parent()? // brain
        .parent()?; // antigravity-*
    let db_path = base.join("conversation_summaries.db");
    if !db_path.is_file() {
        return None;
    }
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(&db_path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::ZERO);
    let sql = "SELECT title, workspace_uris, preview, last_modified_time FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1";
    let fallback_sql =
        "SELECT title, '', '', last_modified_time FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1";
    let mut stmt = conn
        .prepare(sql)
        .or_else(|_| conn.prepare(fallback_sql))
        .ok()?;
    stmt.query_row([session_id], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        ))
    })
    .ok()
    .map(|(title, uris, preview, modified)| {
        let project_dir = serde_json::from_str::<Vec<String>>(&uris)
            .ok()
            .and_then(|v| v.into_iter().next())
            .and_then(|uri| url::Url::parse(&uri).ok()?.to_file_path().ok())
            .map(|p| p.to_string_lossy().into_owned());
        let last_active_at = parse_timestamp_to_ms(&Value::String(modified.clone()))
            .or_else(|| {
                chrono::NaiveDateTime::parse_from_str(&modified, "%Y-%m-%d %H:%M:%S%.f")
                    .ok()
                    .map(|t| t.and_utc().timestamp_millis())
            })
            .filter(|&ms| ms > 0);
        let title_trimmed = title.trim();
        let preview_trimmed = user_request(preview.trim()).trim();
        let title = (!title_trimmed.is_empty())
            .then(|| title_trimmed.to_string())
            .or_else(|| {
                (!preview_trimmed.is_empty())
                    .then(|| truncate_summary(preview_trimmed, TITLE_MAX_CHARS))
            });
        let summary = (!preview_trimmed.is_empty()).then(|| truncate_summary(preview_trimmed, 160));
        SummaryEntry {
            title,
            summary,
            project_dir,
            last_active_at,
        }
    })
}

fn session_id_from_transcript_path(path: &Path) -> Option<(String, &Path)> {
    let session_dir = path.parent()?.parent()?.parent()?;
    let brain_root = session_dir.parent()?;
    let id = session_dir
        .file_name()?
        .to_str()
        .filter(|id| valid_session_id(id))?;
    Some((id.to_string(), brain_root))
}

fn resume_mode_for_brain_root(brain_root: &Path) -> ResumeMode {
    let sources = session_sources();
    let canonical_target = brain_root.canonicalize().ok();
    for source in sources {
        if source.root == brain_root {
            return source.resume;
        }
        if let (Some(left), Some(right)) = (&canonical_target, source.root.canonicalize().ok()) {
            if left == &right {
                return source.resume;
            }
        }
    }
    ResumeMode::Unsupported
}

fn mix_summary_db_into_fingerprint(
    target: &mut FileScanTarget,
    brain_root: &Path,
) -> std::io::Result<()> {
    if let Some(base) = brain_root.parent() {
        cache::mix_sibling_into_fingerprint_strict(
            target,
            &base.join("conversation_summaries.db"),
        )?;
        cache::mix_sibling_into_fingerprint_strict(
            target,
            &base.join("conversation_summaries.db-wal"),
        )?;
    }
    Ok(())
}

pub(crate) fn stream_sessions_cancellable(
    store: Option<&ScanCacheStore>,
    force: bool,
    on_session: &mut dyn FnMut(SessionMeta) -> ControlFlow<()>,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<cache::StreamScanStats, cache::StreamScanStop> {
    let sources = session_sources();
    cache::stream_file_provider_cancellable(
        store,
        PROVIDER_ID,
        force,
        |path| parse_meta_cancellable(path, is_cancelled),
        |_| true,
        fingerprint_target,
        move |on_target, cancel| visit_stream_targets(&sources, on_target, cancel),
        on_session,
        is_cancelled,
    )
}

fn visit_stream_targets(
    sources: &[SessionSource],
    on_target: &mut dyn FnMut(FileScanTarget) -> Result<(), cache::StreamScanStop>,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(), cache::StreamScanStop> {
    if is_cancelled() {
        return Err(cache::StreamScanStop::Cancelled);
    }
    let mut seen_ids = HashSet::new();
    for source in sources {
        if is_cancelled() {
            return Err(cache::StreamScanStop::Cancelled);
        }
        let entries = match fs::read_dir(&source.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                log::warn!(
                    "authoritative Antigravity walk failed at {}: {error}",
                    source.root.display()
                );
                return Err(cache::StreamScanStop::Incomplete);
            }
        };
        let canonical_root = source.root.canonicalize().ok();
        for entry in entries {
            if is_cancelled() {
                return Err(cache::StreamScanStop::Cancelled);
            }
            let entry = entry.map_err(|error| {
                log::warn!(
                    "authoritative Antigravity directory entry failed at {}: {error}",
                    source.root.display()
                );
                cache::StreamScanStop::Incomplete
            })?;
            let is_dir = entry.file_type().map_or(false, |t| t.is_dir());
            if !is_dir {
                continue;
            }
            let Some(id) = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|id| valid_session_id(id))
            else {
                continue;
            };
            let Some(transcript) = valid_transcript(&source.root, canonical_root.as_deref(), &id)
            else {
                continue;
            };
            if !seen_ids.insert(id) {
                continue;
            }
            let Some(mut target) = cache::stat_target_strict(&transcript).map_err(|error| {
                log::warn!(
                    "authoritative Antigravity transcript stat failed at {}: {error}",
                    transcript.display()
                );
                cache::StreamScanStop::Incomplete
            })?
            else {
                continue;
            };
            mix_summary_db_into_fingerprint(&mut target, &source.root).map_err(|error| {
                log::warn!(
                    "authoritative Antigravity summary fingerprint failed at {}: {error}",
                    source.root.display()
                );
                cache::StreamScanStop::Incomplete
            })?;
            on_target(target)?;
        }
    }
    Ok(())
}

fn fingerprint_target(path: &Path) -> std::io::Result<Option<FileScanTarget>> {
    let Some(mut target) = cache::stat_target_strict(path)? else {
        return Ok(None);
    };
    if let Some((_, brain_root)) = session_id_from_transcript_path(path) {
        mix_summary_db_into_fingerprint(&mut target, brain_root)?;
    }
    Ok(Some(target))
}

fn first_prompt_text(rows: &[Value]) -> Option<&str> {
    rows.iter()
        .filter(|v| v["type"] == "USER_INPUT")
        .filter_map(|v| v["content"].as_str())
        .filter(|raw| !is_settings_change_only(raw))
        .map(user_request)
        .map(str::trim)
        .find(|s| !s.is_empty())
}

fn parse_meta_cancellable(
    path: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<SessionMeta>, cache::StreamScanStop> {
    let Some((session_id, brain_root)) = session_id_from_transcript_path(path) else {
        return Ok(None);
    };
    let summary = read_summary_entry(path, &session_id);
    let resume_command = resume_mode_for_brain_root(brain_root).command(&session_id);

    let rows = match records_cancellable(path, is_cancelled) {
        Ok(rows) => rows,
        Err(_) if is_cancelled() => return Err(cache::StreamScanStop::Cancelled),
        Err(error) => {
            log::warn!(
                "authoritative Antigravity transcript read failed at {}: {error}",
                path.display()
            );
            return Err(cache::StreamScanStop::Incomplete);
        }
    };
    if is_cancelled() {
        return Err(cache::StreamScanStop::Cancelled);
    }

    let has_user_input = rows.iter().any(|v| v["type"] == "USER_INPUT");
    if summary.is_none() && !has_user_input {
        return Ok(None);
    }

    let first_prompt = first_prompt_text(&rows);
    let created_at = rows
        .iter()
        .find_map(timestamp)
        .or_else(|| file_modified_ms(path));
    let last_active_at = summary
        .as_ref()
        .and_then(|s| s.last_active_at)
        .or_else(|| rows.iter().filter_map(timestamp).max())
        .or(created_at);
    let title = summary
        .as_ref()
        .and_then(|s| s.title.clone())
        .or_else(|| first_prompt.map(|s| truncate_summary(s, TITLE_MAX_CHARS)))
        .or_else(|| {
            summary
                .as_ref()
                .and_then(|s| s.project_dir.as_deref())
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| Some(session_id.clone()));
    let summary_text = summary
        .as_ref()
        .and_then(|s| s.summary.clone())
        .or_else(|| first_prompt.map(|s| truncate_summary(s, 160)));
    let project_dir = summary.and_then(|s| s.project_dir);

    Ok(Some(SessionMeta {
        provider_id: PROVIDER_ID.to_string(),
        session_id,
        title,
        summary: summary_text,
        project_dir,
        created_at,
        source_mtime_ns: None,
        last_active_at,
        source_path: Some(path.to_string_lossy().into_owned()),
        resume_command,
        usage: None,
    }))
}

pub(crate) fn load_messages_cancellable(
    path: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<SessionMessageBatch, String> {
    let rows = records_cancellable(path, is_cancelled)?;
    let mut batch = SessionMessageBatchBuilder::new();
    for row in rows {
        if is_cancelled() {
            return Err("Session message preview was cancelled".to_string());
        }
        let Some(message) = parse_transcript_value(&row) else {
            continue;
        };
        if batch.push(message).is_break() {
            break;
        }
    }
    Ok(batch.finish())
}

pub(crate) fn search_session_cancellable(
    meta: &SessionMeta,
    needle: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<SessionSearchHit> {
    if is_cancelled() {
        return None;
    }
    let source_path = meta.source_path.as_deref()?;
    let rows = records_cancellable(Path::new(source_path), is_cancelled).ok()?;
    let mut snippets: Vec<SearchSnippet> = Vec::new();
    const MAX_SNIPPETS: usize = 5;

    for row in rows {
        if is_cancelled() {
            return None;
        }
        let Some(message) = parse_transcript_value(&row) else {
            continue;
        };
        if let Some(snippet) =
            build_snippet_cancellable(&message.content, needle, is_cancelled).ok()?
        {
            snippets.push(SearchSnippet {
                role: message.role,
                snippet,
            });
            if snippets.len() >= MAX_SNIPPETS {
                break;
            }
        }
    }
    if is_cancelled() || snippets.is_empty() {
        return None;
    }
    Some(SessionSearchHit {
        provider_id: PROVIDER_ID.to_string(),
        session_id: meta.session_id.clone(),
        source_path: source_path.to_string(),
        snippets,
    })
}

pub fn delete_session(session_id: &str, source_path: &Path) -> Result<bool, String> {
    if !valid_session_id(session_id) {
        return Err(format!("Invalid Antigravity session ID: {session_id}"));
    }
    if !source_path.exists() {
        return Err(format!(
            "session source not found: {}",
            source_path.display()
        ));
    }
    let validated_source = source_path.canonicalize().map_err(|e| {
        format!(
            "Failed to resolve session source {}: {e}",
            source_path.display()
        )
    })?;

    let matched = session_sources().into_iter().find(|source| {
        source
            .root
            .canonicalize()
            .ok()
            .is_some_and(|canonical_root| validated_source.starts_with(&canonical_root))
    });

    let Some(source) = matched else {
        return Err(format!(
            "Session source path is outside provider root: {}",
            source_path.display()
        ));
    };

    if !source.resume.is_deletable() {
        return Err("Delete this session in Antigravity".to_string());
    }

    let canonical_root = source.root.canonicalize().map_err(|e| {
        format!(
            "Failed to resolve session root {}: {e}",
            source.root.display()
        )
    })?;
    let expected_session_dir = canonical_root.join(session_id);
    if !validated_source.starts_with(&expected_session_dir) {
        return Err(format!(
            "Antigravity session path {} does not match session ID {session_id}",
            source_path.display()
        ));
    }

    fs::remove_dir_all(&expected_session_dir).map_err(|e| {
        format!(
            "Failed to delete Antigravity session {}: {e}",
            expected_session_dir.display()
        )
    })?;

    if let Some(base) = canonical_root.parent() {
        let conv_dir = base.join("conversations");
        for ext in ["db", "db-wal", "db-shm"] {
            let candidate = conv_dir.join(format!("{session_id}.{ext}"));
            let _ = fs::remove_file(candidate);
        }
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use serial_test::serial;

    fn write_transcript(brain_root: &Path, id: &str, rows: &[Value]) -> PathBuf {
        let dir = brain_root.join(id).join(".system_generated").join("logs");
        fs::create_dir_all(&dir).expect("mkdir transcript");
        let path = dir.join("transcript_full.jsonl");
        let content: String = rows.iter().map(|r| format!("{r}\n")).collect();
        fs::write(&path, content).expect("write transcript");
        path
    }

    #[test]
    fn user_request_and_settings_change_helpers_strip_wrappers() {
        assert_eq!(
            user_request("<USER_REQUEST>\nFix bug\n</USER_REQUEST>\n<ADDITIONAL_METADATA/>"),
            "Fix bug"
        );
        assert_eq!(
            user_request("<t3_code_instructions>ignore</t3_code_instructions><user_request>\nActual task\n</user_request>"),
            "Actual task"
        );
        assert_eq!(
            model_from_settings_change(
                "<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 3.8 Flash (High).\n</USER_SETTINGS_CHANGE>"
            ),
            Some("Gemini 3.8 Flash (High)".to_string())
        );
        assert_eq!(
            model_from_settings_change(
                "The user changed setting `Model Selection` from X to None."
            ),
            None
        );
    }

    #[test]
    #[serial]
    fn stream_sessions_scans_cli_and_desktop_and_deduplicates_cli_first() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _env = crate::test_support::TestEnvGuard::set_home(tmp.path());
        let gemini = tmp.path().join(".gemini");
        let cli_brain = gemini.join("antigravity-cli").join("brain");
        let desk_brain = gemini.join("antigravity").join("brain");

        write_transcript(
            &cli_brain,
            "shared-1",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>CLI prompt</USER_REQUEST>", "created_at": "2026-04-01T10:00:00Z"}),
            ],
        );
        write_transcript(
            &desk_brain,
            "shared-1",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>Desktop duplicate</USER_REQUEST>", "created_at": "2026-04-01T10:00:00Z"}),
            ],
        );
        write_transcript(
            &desk_brain,
            "desk-only-2",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>Desktop prompt</USER_REQUEST>", "created_at": "2026-04-01T11:00:00Z"}),
            ],
        );

        let mut sessions = Vec::new();
        stream_sessions_cancellable(
            None,
            false,
            &mut |meta| {
                sessions.push(meta);
                ControlFlow::Continue(())
            },
            &|| false,
        )
        .expect("stream sessions");

        assert_eq!(sessions.len(), 2);
        let cli_item = sessions
            .iter()
            .find(|s| s.session_id == "shared-1")
            .expect("cli session");
        assert_eq!(cli_item.title.as_deref(), Some("CLI prompt"));
        assert_eq!(
            cli_item.resume_command.as_deref(),
            Some("agy --conversation=shared-1")
        );
        let desk_item = sessions
            .iter()
            .find(|s| s.session_id == "desk-only-2")
            .expect("desktop session");
        assert_eq!(desk_item.title.as_deref(), Some("Desktop prompt"));
        assert_eq!(desk_item.resume_command, None);
    }

    #[test]
    fn load_messages_and_search_deduplicate_rewritten_steps() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = write_transcript(
            &tmp.path().join("brain"),
            "conv-abc",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "The user changed setting `Model Selection` from None to Gemini 3.8 Flash (High)."}),
                json!({"step_index": 1, "type": "USER_INPUT", "content": "<USER_REQUEST>Inspect alpha</USER_REQUEST>"}),
                json!({"step_index": 2, "type": "PLANNER_RESPONSE", "status": "RUNNING", "content": "partial"}),
                json!({"step_index": 2, "type": "PLANNER_RESPONSE", "status": "DONE", "content": "Final alpha response"}),
            ],
        );

        let batch = load_messages_cancellable(&path, &|| false).expect("load messages");
        assert_eq!(batch.messages.len(), 2);
        assert_eq!(batch.messages[0].role, "user");
        assert_eq!(batch.messages[0].content, "Inspect alpha");
        assert_eq!(batch.messages[1].role, "assistant");
        assert_eq!(batch.messages[1].content, "Final alpha response");

        let meta = SessionMeta {
            provider_id: "agy".to_string(),
            session_id: "conv-abc".to_string(),
            source_path: Some(path.to_string_lossy().into_owned()),
            ..SessionMeta::default()
        };
        let hit = search_session_cancellable(&meta, "final alpha", &|| false).expect("search hit");
        assert_eq!(hit.snippets.len(), 1);
        assert_eq!(hit.snippets[0].role, "assistant");
    }

    #[test]
    #[serial]
    fn delete_session_allows_cli_root_and_rejects_desktop_and_outside_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let _env = crate::test_support::TestEnvGuard::set_home(tmp.path());
        let gemini = tmp.path().join(".gemini");
        let cli_base = gemini.join("antigravity-cli");
        let cli_brain = cli_base.join("brain");
        let desk_brain = gemini.join("antigravity").join("brain");

        let cli_path = write_transcript(
            &cli_brain,
            "cli-del-1",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>hi</USER_REQUEST>"}),
            ],
        );
        let conv_dir = cli_base.join("conversations");
        fs::create_dir_all(&conv_dir).unwrap();
        let db_file = conv_dir.join("cli-del-1.db");
        fs::write(&db_file, b"sqlite").unwrap();

        let desk_path = write_transcript(
            &desk_brain,
            "desk-del-2",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>hi</USER_REQUEST>"}),
            ],
        );

        let outside = write_transcript(
            &tmp.path().join("other").join("brain"),
            "ext-3",
            &[
                json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_REQUEST>hi</USER_REQUEST>"}),
            ],
        );

        assert!(delete_session("cli-del-1", &cli_path).expect("cli delete"));
        assert!(!cli_brain.join("cli-del-1").exists());
        assert!(!db_file.exists());

        let desk_err = delete_session("desk-del-2", &desk_path).expect_err("desktop rejected");
        assert!(desk_err.contains("Delete this session in Antigravity"));

        let out_err = delete_session("ext-3", &outside).expect_err("outside rejected");
        assert!(out_err.contains("outside provider root"));
    }

    #[test]
    fn summary_db_wal_change_updates_fingerprint() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let brain = tmp.path().join("brain");
        fs::create_dir_all(&brain).unwrap();
        let db_path = tmp.path().join("conversation_summaries.db");
        let wal_path = tmp.path().join("conversation_summaries.db-wal");
        fs::write(&db_path, b"db").unwrap();
        fs::write(&wal_path, b"wal-v1").unwrap();

        let mut target_a = FileScanTarget {
            path: brain.join("conv-1.jsonl"),
            source_mtime_ns: 0,
            mtime_ns: 0,
            size: 0,
        };
        mix_summary_db_into_fingerprint(&mut target_a, &brain).unwrap();

        fs::write(&wal_path, b"wal-v2-longer").unwrap();
        let mut target_b = FileScanTarget {
            path: brain.join("conv-1.jsonl"),
            source_mtime_ns: 0,
            mtime_ns: 0,
            size: 0,
        };
        mix_summary_db_into_fingerprint(&mut target_b, &brain).unwrap();
        assert_ne!(
            (target_a.mtime_ns, target_a.size),
            (target_b.mtime_ns, target_b.size)
        );
    }
}
