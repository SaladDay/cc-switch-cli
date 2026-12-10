//! Integration-level shrinking property tests over public `cc_switch_lib` APIs.

use std::collections::HashMap;
use std::fmt::Debug;
use std::path::Path;

use cc_switch_lib::live::project::claude::{project_onto, ClaudeProjection};
use cc_switch_lib::{
    get_claude_mcp_path, import_from_claude, import_from_gemini, parse_deeplink_url, Database,
    McpApps, McpServer, MultiAppConfig, Provider,
};
use serde_json::{json, Map, Value};

#[path = "support.rs"]
mod support;
use support::{ensure_test_home, lock_test_mutex, reset_test_fs};

#[derive(Clone, Debug)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_usize(&mut self, max_inclusive: usize) -> usize {
        if max_inclusive == 0 {
            return 0;
        }
        (self.next_u64() % (max_inclusive as u64 + 1)) as usize
    }

    fn gen_u64(&mut self, min_inclusive: u64, max_inclusive: u64) -> u64 {
        if min_inclusive >= max_inclusive {
            return min_inclusive;
        }
        let span = max_inclusive - min_inclusive + 1;
        min_inclusive + (self.next_u64() % span)
    }

    fn gen_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn choose<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.gen_usize(slice.len() - 1)]
    }
}

trait Shrink: Sized + Clone + Debug {
    fn candidates(&self) -> Vec<Self>;
}

impl Shrink for usize {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        if *self == 0 {
            return out;
        }
        out.push(0);
        if *self > 1 {
            out.push(*self / 2);
            out.push(*self - 1);
        }
        out
    }
}

impl Shrink for u64 {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        if *self == 0 {
            return out;
        }
        out.push(0);
        if *self > 1 {
            out.push(*self / 2);
            out.push(*self - 1);
        }
        out
    }
}

impl Shrink for bool {
    fn candidates(&self) -> Vec<Self> {
        if *self {
            vec![false]
        } else {
            Vec::new()
        }
    }
}

impl Shrink for String {
    fn candidates(&self) -> Vec<Self> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out = vec![String::new()];
        if self.chars().count() > 1 {
            let cut = self
                .char_indices()
                .nth(self.chars().count() / 2)
                .map(|(i, _)| i)
                .unwrap_or(self.len());
            out.push(self[..cut].to_string());
        }
        out
    }
}

impl<T: Shrink> Shrink for Option<T> {
    fn candidates(&self) -> Vec<Self> {
        match self {
            None => Vec::new(),
            Some(v) => {
                let mut out = vec![None];
                for c in v.candidates().into_iter().take(2) {
                    out.push(Some(c));
                }
                out
            }
        }
    }
}

impl<T: Shrink> Shrink for Vec<T> {
    fn candidates(&self) -> Vec<Self> {
        if self.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if self.len() > 1 {
            let mid = self.len() / 2;
            out.push(self[..mid].to_vec());
            out.push(self[mid..].to_vec());
        }
        for i in 0..self.len().min(6) {
            let mut removed = self.clone();
            removed.remove(i);
            out.push(removed);
        }
        out
    }
}

impl<A: Shrink, B: Shrink> Shrink for (A, B) {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.candidates().into_iter().take(4) {
            out.push((a, self.1.clone()));
        }
        for b in self.1.candidates().into_iter().take(4) {
            out.push((self.0.clone(), b));
        }
        out
    }
}

impl<A: Shrink, B: Shrink, C: Shrink> Shrink for (A, B, C) {
    fn candidates(&self) -> Vec<Self> {
        let mut out = Vec::new();
        for a in self.0.candidates().into_iter().take(3) {
            out.push((a, self.1.clone(), self.2.clone()));
        }
        for b in self.1.candidates().into_iter().take(3) {
            out.push((self.0.clone(), b, self.2.clone()));
        }
        for c in self.2.candidates().into_iter().take(3) {
            out.push((self.0.clone(), self.1.clone(), c));
        }
        out
    }
}

fn shrink_minimal<T: Shrink>(initial: T, prop: &mut impl FnMut(&T) -> Result<(), String>) -> T {
    let mut current = initial;
    for _ in 0..48 {
        let mut improved = false;
        for cand in current.candidates() {
            if prop(&cand).is_err() {
                current = cand;
                improved = true;
                break;
            }
        }
        if !improved {
            break;
        }
    }
    current
}

fn forall<T: Shrink>(
    name: &str,
    seed: u64,
    cases: usize,
    mut gen: impl FnMut(&mut SplitMix64) -> T,
    mut prop: impl FnMut(&T) -> Result<(), String>,
) {
    let mut rng = SplitMix64::new(seed);
    for case_idx in 0..cases {
        let input = gen(&mut rng);
        if let Err(err) = prop(&input) {
            let shrunk = shrink_minimal(input.clone(), &mut prop);
            let shrunk_err = prop(&shrunk).err().unwrap_or(err);
            panic!(
                "property `{name}` failed at case {case_idx}/{cases} (seed={seed:#x}): {shrunk_err}\n  minimal counterexample: {shrunk:?}"
            );
        }
    }
}

#[test]
fn prop_failover_queue_never_emptied_while_active() {
    forall(
        "failover_queue_never_emptied_while_active",
        0xFA11_0017,
        48,
        |rng| {
            let count = rng.gen_usize(4) + 1;
            let op_count = rng.gen_usize(12) + 1;
            let mut ops = Vec::with_capacity(op_count);
            for _ in 0..op_count {
                ops.push((rng.gen_usize(2), rng.gen_usize(count.saturating_sub(1))));
            }
            (count, ops)
        },
        |(count, ops)| {
            let db = Database::memory().map_err(|e| e.to_string())?;
            for i in 0..*count {
                let id = format!("p-{i}");
                let p = Provider::with_id(
                    id.clone(),
                    id.clone(),
                    json!({ "env": { "ANTHROPIC_BASE_URL": "https://example.com" } }),
                    None,
                );
                db.save_provider("claude", &p).map_err(|e| e.to_string())?;
                db.add_to_failover_queue("claude", &id)
                    .map_err(|e| e.to_string())?;
            }
            db.set_proxy_flags_sync("claude", true, true)
                .map_err(|e| e.to_string())?;

            for &(op, idx) in ops {
                let id = format!("p-{}", idx % count.max(&1));
                match op % 3 {
                    0 => {
                        let _ = db.add_to_failover_queue("claude", &id);
                    }
                    1 => {
                        let before = db
                            .get_failover_queue("claude")
                            .map_err(|e| e.to_string())?
                            .len();
                        let res = db.remove_from_failover_queue("claude", &id);
                        let is_only = before == 1
                            && db
                                .get_failover_queue("claude")
                                .map_err(|e| e.to_string())?
                                .iter()
                                .any(|item| item.provider_id == id);
                        if is_only && res.is_ok() {
                            return Err(
                                "last failover provider removal unexpectedly succeeded".into()
                            );
                        }
                    }
                    _ => {
                        if db.clear_failover_queue("claude").is_ok() {
                            return Err("clear_failover_queue succeeded while active".into());
                        }
                    }
                }
                if db
                    .get_failover_queue("claude")
                    .map_err(|e| e.to_string())?
                    .is_empty()
                {
                    return Err("active failover queue became empty".into());
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_provider_sort_order_is_total_and_deterministic() {
    forall(
        "provider_sort_order_is_total_and_deterministic",
        0x5047_0018,
        48,
        |rng| {
            let n = rng.gen_usize(7) + 1;
            let mut specs = Vec::with_capacity(n);
            for i in 0..n {
                let sort_idx = if rng.gen_bool() {
                    Some(rng.gen_usize(10))
                } else {
                    None
                };
                let created_at = rng.gen_u64(1000, 1005);
                specs.push((format!("id-{:02}", n - i), (sort_idx, created_at)));
            }
            specs
        },
        |specs| {
            let db = Database::memory().map_err(|e| e.to_string())?;
            for (id, (sort_idx, created_at)) in specs {
                let mut p = Provider::with_id(
                    id.clone(),
                    id.clone(),
                    json!({ "env": { "ANTHROPIC_BASE_URL": "https://example.com" } }),
                    None,
                );
                p.sort_index = *sort_idx;
                p.created_at = Some(*created_at as i64);
                p.in_failover_queue = true;
                db.save_provider("claude", &p).map_err(|e| e.to_string())?;
            }

            let queue = db.get_failover_queue("claude").map_err(|e| e.to_string())?;
            let queue_ids: Vec<&str> = queue.iter().map(|item| item.provider_id.as_str()).collect();

            let mut expected: Vec<(usize, &str)> = queue
                .iter()
                .map(|item| {
                    (
                        item.sort_index.unwrap_or(999_999),
                        item.provider_id.as_str(),
                    )
                })
                .collect();
            expected.sort();
            let expected_ids: Vec<&str> = expected.into_iter().map(|(_, id)| id).collect();
            if queue_ids != expected_ids {
                return Err(format!(
                    "failover queue order mismatch: got {queue_ids:?}, expected {expected_ids:?}"
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_mcp_import_preserves_existing_and_is_idempotent() {
    let _guard = lock_test_mutex();
    forall(
        "mcp_import_preserves_existing_and_is_idempotent",
        0x4C90_0019,
        32,
        |rng| {
            let count = rng.gen_usize(4) + 1;
            let mut servers = Vec::with_capacity(count);
            for i in 0..count {
                let is_sse = rng.gen_bool();
                let pre_exists_in_codex = rng.gen_bool();
                servers.push((i, is_sse, pre_exists_in_codex));
            }
            servers
        },
        |servers| {
            reset_test_fs();
            let home = ensure_test_home();

            let mut claude_mcp = Map::new();
            let mut config = MultiAppConfig::default();
            let mut existing = HashMap::new();

            for &(idx, is_sse, pre_codex) in servers {
                let id = format!("srv-{idx}");
                let server_json = if is_sse {
                    json!({ "type": "sse", "url": format!("https://mcp-{idx}.example.com/sse") })
                } else {
                    json!({ "command": "npx", "args": ["-y", format!("pkg-{idx}")] })
                };
                claude_mcp.insert(id.clone(), server_json.clone());

                if pre_codex {
                    existing.insert(
                        id.clone(),
                        McpServer {
                            id: id.clone(),
                            name: id,
                            server: server_json,
                            apps: McpApps {
                                claude: false,
                                codex: true,
                                gemini: false,
                                opencode: false,
                                hermes: false,
                                agy: false,
                            },
                            description: None,
                            homepage: None,
                            docs: None,
                            tags: Vec::new(),
                        },
                    );
                }
            }
            if !existing.is_empty() {
                config.mcp.servers = Some(existing);
            }

            let claude_path = get_claude_mcp_path();
            if let Some(parent) = claude_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(
                &claude_path,
                serde_json::to_vec_pretty(&json!({ "mcpServers": claude_mcp }))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

            let gemini_dir = home.join(".gemini");
            std::fs::create_dir_all(&gemini_dir).map_err(|e| e.to_string())?;
            std::fs::write(
                gemini_dir.join("settings.json"),
                serde_json::to_vec_pretty(&json!({ "mcpServers": claude_mcp }))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

            let changed1 = import_from_claude(&mut config).map_err(|e| e.to_string())?;
            let changed2 = import_from_claude(&mut config).map_err(|e| e.to_string())?;
            if changed1 == 0 || changed2 != 0 {
                return Err(format!(
                    "expected first import > 0 and second == 0, got ({changed1}, {changed2})"
                ));
            }
            let _ = import_from_gemini(&mut config).map_err(|e| e.to_string())?;
            let gem2 = import_from_gemini(&mut config).map_err(|e| e.to_string())?;
            if gem2 != 0 {
                return Err(format!("second gemini import not idempotent: {gem2}"));
            }

            let map = config
                .mcp
                .servers
                .as_ref()
                .ok_or_else(|| "missing imported servers".to_string())?;
            for &(idx, _, pre_codex) in servers {
                let id = format!("srv-{idx}");
                let entry = map
                    .get(&id)
                    .ok_or_else(|| format!("missing imported server {id}"))?;
                if !entry.apps.claude || !entry.apps.gemini {
                    return Err(format!("server {id} missing claude/gemini enablement"));
                }
                if entry.apps.codex != pre_codex {
                    return Err(format!("server {id} lost codex enablement={pre_codex}"));
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_database_export_sql_and_import_roundtrip_preserves_providers() {
    forall(
        "database_export_sql_and_import_roundtrip_preserves_providers",
        0x501D_0020,
        32,
        |rng| {
            let count = rng.gen_usize(5) + 1;
            let active_idx = rng.gen_usize(count - 1);
            let mut apps = Vec::with_capacity(count);
            for i in 0..count {
                let app = (*rng.choose(&["claude", "codex", "gemini"])).to_string();
                let sort_idx = rng.gen_usize(10);
                apps.push((i, app, sort_idx));
            }
            (apps, active_idx)
        },
        |(specs, active_idx)| {
            let src = Database::memory().map_err(|e| e.to_string())?;
            for &(i, ref app, sort_idx) in specs {
                let id = format!("rt-{i}");
                let mut p = Provider::with_id(
                    id.clone(),
                    format!("Provider {i}"),
                    json!({ "env": { "BASE": format!("https://{i}.example.com") } }),
                    None,
                );
                p.sort_index = Some(sort_idx);
                src.save_provider(app, &p).map_err(|e| e.to_string())?;
                if i == *active_idx {
                    src.set_current_provider(app, &id)
                        .map_err(|e| e.to_string())?;
                }
            }

            let sql = src.export_sql_string().map_err(|e| e.to_string())?;
            let dst = Database::memory().map_err(|e| e.to_string())?;
            dst.import_sql_string(&sql).map_err(|e| e.to_string())?;

            for app in ["claude", "codex", "gemini"] {
                let src_map = src.get_all_providers(app).map_err(|e| e.to_string())?;
                let dst_map = dst.get_all_providers(app).map_err(|e| e.to_string())?;
                if src_map.len() != dst_map.len() {
                    return Err(format!(
                        "{app} provider count mismatch: {} vs {}",
                        src_map.len(),
                        dst_map.len()
                    ));
                }
                for (id, sp) in &src_map {
                    let dp = dst_map
                        .get(id)
                        .ok_or_else(|| format!("missing provider {id}"))?;
                    if sp.name != dp.name || sp.settings_config != dp.settings_config {
                        return Err(format!(
                            "provider {id} content changed across SQL roundtrip"
                        ));
                    }
                }
                if src.get_current_provider(app).map_err(|e| e.to_string())?
                    != dst.get_current_provider(app).map_err(|e| e.to_string())?
                {
                    return Err(format!("current provider mismatch for {app}"));
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_deeplink_parser_total_and_rejects_invalid_schemes() {
    forall(
        "deeplink_parser_total_and_rejects_invalid_schemes",
        0xDEE9_0021,
        128,
        |rng| {
            let scheme =
                (*rng.choose(&["http", "https", "file", "javascript", "ccswitch", ""])).to_string();
            let resource =
                (*rng.choose(&["provider", "prompt", "mcp", "skill", "bad"])).to_string();
            let app = (*rng.choose(&["claude", "codex", "gemini", "unknown"])).to_string();
            (scheme, resource, app)
        },
        |(scheme, resource, app)| {
            let url = format!("{scheme}://v1/import?resource={resource}&app={app}&name=Demo");
            let parsed = parse_deeplink_url(&url);
            if scheme != "ccswitch" && parsed.is_ok() {
                return Err(format!("accepted non-ccswitch scheme {scheme:?}: {url}"));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_live_projection_patch_idempotent_on_arbitrary_keys() {
    forall(
        "live_projection_patch_idempotent_on_arbitrary_keys",
        0x11FE_0022,
        64,
        |rng| {
            let has_model = rng.gen_bool();
            let model = (*rng.choose(&["claude-sonnet-4-6", "claude-opus-4-6"])).to_string();
            let keep_hook = rng.gen_bool();
            let base_url = format!("https://ep-{}.example.com", rng.gen_u64(1, 999));
            (has_model, model, (keep_hook, base_url))
        },
        |(has_model, model, (keep_hook, base_url))| {
            let mut settings = json!({
                "env": {
                    "ANTHROPIC_BASE_URL": base_url,
                    "ANTHROPIC_AUTH_TOKEN": "tok-test"
                }
            });
            if *has_model {
                settings["model"] = Value::String(model.clone());
            }
            let target = ClaudeProjection::of(&settings);
            let mut live = json!({
                "env": { "CUSTOM_USER_VAR": "preserve-me" }
            });
            if *keep_hook {
                live["hooks"] = json!({"PreToolUse": []});
            }

            let path = Path::new("/tmp/settings.json");
            let once = project_onto(path, &live, None, &target).map_err(|e| e.to_string())?;
            let twice =
                project_onto(path, &once, Some(&target), &target).map_err(|e| e.to_string())?;
            if once != twice {
                return Err("ClaudeProjection::project_onto was not idempotent".into());
            }
            if once.pointer("/env/CUSTOM_USER_VAR").and_then(Value::as_str) != Some("preserve-me") {
                return Err("unrelated user env variable lost during projection".into());
            }
            if *keep_hook && once.get("hooks").is_none() {
                return Err("unrelated user hooks key lost during projection".into());
            }
            Ok(())
        },
    );
}
