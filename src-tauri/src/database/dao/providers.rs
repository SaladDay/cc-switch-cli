//! 供应商数据访问对象
//!
//! 提供供应商（Provider）的 CRUD 操作。

use crate::app_config::{AppType, McpServer, MultiAppConfig};
use crate::database::dao::providers_seed::{is_official_seed_id, OFFICIAL_SEEDS};
use crate::database::{lock_conn, Database};
use crate::error::AppError;
use crate::provider::{Provider, ProviderMeta};
use indexmap::IndexMap;
use rusqlite::{params, Connection, Transaction};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

fn provider_persisted_fields_eq(existing: &Provider, desired: &Provider) -> bool {
    if existing.name != desired.name
        || existing.settings_config != desired.settings_config
        || existing.website_url != desired.website_url
        || existing.category != desired.category
        || existing.created_at != desired.created_at
        || existing.sort_index != desired.sort_index
        || existing.notes != desired.notes
        || existing.icon != desired.icon
        || existing.icon_color != desired.icon_color
    {
        return false;
    }

    let mut existing_meta = existing.meta.clone().unwrap_or_default();
    existing_meta.custom_endpoints.clear();
    let mut desired_meta = desired.meta.clone().unwrap_or_default();
    desired_meta.custom_endpoints.clear();

    serde_json::to_value(&existing_meta).ok() == serde_json::to_value(&desired_meta).ok()
}

fn mcp_server_eq(a: &McpServer, b: &McpServer) -> bool {
    a.id == b.id
        && a.name == b.name
        && a.server == b.server
        && a.apps.claude == b.apps.claude
        && a.apps.codex == b.apps.codex
        && a.apps.gemini == b.apps.gemini
        && a.apps.opencode == b.apps.opencode
        && a.apps.hermes == b.apps.hermes
        && a.apps.agy == b.apps.agy
        && a.description == b.description
        && a.homepage == b.homepage
        && a.docs == b.docs
        && a.tags == b.tags
}

impl Database {
    pub(crate) fn unbind_codex_managed_accounts(
        &self,
        account_ids: &[String],
    ) -> Result<Vec<String>, AppError> {
        if account_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = lock_conn!(self.conn);
        let tx = conn
            .transaction()
            .map_err(|e| AppError::Database(e.to_string()))?;
        let rows = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, meta, settings_config, category,
                        trim(json_extract(meta, '$.authBinding.accountId')) FROM providers
                 WHERE app_type = 'codex'
                   AND json_extract(meta, '$.authBinding.source') = 'managed_account'
                   AND json_extract(meta, '$.authBinding.authProvider') = 'codex_oauth'
                 ORDER BY id",
                )
                .map_err(|e| AppError::Database(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })
                .map_err(|e| AppError::Database(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| AppError::Database(e.to_string()))?
        };
        let mut affected = Vec::new();
        for (id, meta_text, settings_text, category, bound) in rows {
            if !bound.is_some_and(|bound| account_ids.iter().any(|id| id.trim() == bound)) {
                continue;
            }
            let parse_error = |error: serde_json::Error| {
                AppError::Database(format!("供应商 {id} 配置无效: {error}"))
            };
            let mut meta: serde_json::Value =
                serde_json::from_str(&meta_text).map_err(parse_error)?;
            let mut settings: serde_json::Value =
                serde_json::from_str(&settings_text).map_err(parse_error)?;
            let mut provider = Provider::with_id(id.clone(), String::new(), settings.clone(), None);
            provider.category = category;
            provider.meta = Some(serde_json::from_value(meta.clone()).map_err(parse_error)?);
            if provider.category.is_none() && provider.is_codex_official() {
                provider.category = Some("official".to_string());
            }
            meta.as_object_mut()
                .ok_or_else(|| AppError::Config(format!("供应商 {id} 的 meta 必须是对象")))?
                .remove("authBinding");
            // The CLI uses providerType to opt into managed quota queries. An
            // unbound official row must not start querying the default account.
            if meta.get("providerType").and_then(serde_json::Value::as_str) == Some("codex_oauth") {
                meta.as_object_mut()
                    .expect("validated metadata")
                    .remove("providerType");
            }
            settings
                .as_object_mut()
                .ok_or_else(|| {
                    AppError::Config(format!("供应商 {id} 的 settings_config 必须是对象"))
                })?
                .insert("auth".to_string(), serde_json::json!({}));
            tx.execute(
                "UPDATE providers SET meta = ?1, settings_config = ?2, category = ?3
                 WHERE app_type = 'codex' AND id = ?4",
                params![
                    meta.to_string(),
                    settings.to_string(),
                    provider.category,
                    id
                ],
            )
            .map_err(|e| AppError::Database(e.to_string()))?;
            affected.push(id);
        }
        tx.commit().map_err(|e| AppError::Database(e.to_string()))?;
        Ok(affected)
    }

    /// 获取指定应用类型的所有供应商
    pub(crate) fn get_all_providers_on_conn(
        conn: &Connection,
        app_type: &str,
    ) -> Result<IndexMap<String, Provider>, AppError> {
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, settings_config, website_url, category, created_at, sort_index, notes, icon, icon_color, meta, in_failover_queue
             FROM providers WHERE app_type = ?1
             ORDER BY COALESCE(sort_index, 999999), created_at ASC, id ASC"
        ).map_err(|e| AppError::Database(e.to_string()))?;

        let provider_iter = stmt
            .query_map(params![app_type], |row| {
                let id: String = row.get(0)?;
                let name: String = row.get(1)?;
                let settings_config_str: String = row.get(2)?;
                let website_url: Option<String> = row.get(3)?;
                let category: Option<String> = row.get(4)?;
                let created_at: Option<i64> = row.get(5)?;
                let sort_index: Option<usize> = row.get(6)?;
                let notes: Option<String> = row.get(7)?;
                let icon: Option<String> = row.get(8)?;
                let icon_color: Option<String> = row.get(9)?;
                let meta_str: String = row.get(10)?;
                let in_failover_queue: bool = row.get(11)?;

                let settings_config =
                    serde_json::from_str(&settings_config_str).unwrap_or(serde_json::Value::Null);
                let meta: ProviderMeta = serde_json::from_str(&meta_str).unwrap_or_default();

                Ok((
                    id.clone(),
                    Provider {
                        id,
                        name,
                        settings_config,
                        website_url,
                        category,
                        created_at,
                        sort_index,
                        notes,
                        meta: Some(meta),
                        icon,
                        icon_color,
                        in_failover_queue,
                    },
                ))
            })
            .map_err(|e| AppError::Database(e.to_string()))?;

        let mut providers = IndexMap::new();
        for provider_res in provider_iter {
            let (id, provider) = provider_res.map_err(|e| AppError::Database(e.to_string()))?;
            providers.insert(id, provider);
        }

        if !providers.is_empty() {
            let mut stmt_endpoints = conn
                .prepare_cached(
                    "SELECT provider_id, url, added_at
                     FROM provider_endpoints
                     WHERE app_type = ?1
                     ORDER BY added_at ASC, url ASC",
                )
                .map_err(|e| AppError::Database(e.to_string()))?;

            let endpoints_iter = stmt_endpoints
                .query_map(params![app_type], |row| {
                    let provider_id: String = row.get(0)?;
                    let url: String = row.get(1)?;
                    let added_at: Option<i64> = row.get(2)?;
                    Ok((provider_id, url, added_at.unwrap_or(0)))
                })
                .map_err(|e| AppError::Database(e.to_string()))?;

            let mut endpoints_by_provider: HashMap<
                String,
                HashMap<String, crate::settings::CustomEndpoint>,
            > = HashMap::new();
            for ep_res in endpoints_iter {
                let (provider_id, url, added_at) =
                    ep_res.map_err(|e| AppError::Database(e.to_string()))?;
                endpoints_by_provider
                    .entry(provider_id)
                    .or_default()
                    .insert(
                        url.clone(),
                        crate::settings::CustomEndpoint {
                            url,
                            added_at,
                            last_used: None,
                        },
                    );
            }

            for (provider_id, custom_endpoints) in endpoints_by_provider {
                if let Some(provider) = providers.get_mut(&provider_id) {
                    if let Some(meta) = &mut provider.meta {
                        meta.custom_endpoints = custom_endpoints;
                    }
                }
            }
        }

        Ok(providers)
    }

    pub fn get_all_providers(
        &self,
        app_type: &str,
    ) -> Result<IndexMap<String, Provider>, AppError> {
        let conn = lock_conn!(self.conn);
        Self::get_all_providers_on_conn(&conn, app_type)
    }

    pub(crate) fn get_current_provider_on_conn(
        conn: &Connection,
        app_type: &str,
    ) -> Result<Option<String>, AppError> {
        let mut stmt = conn
            .prepare_cached(
                "SELECT id FROM providers WHERE app_type = ?1 AND is_current = 1 LIMIT 1",
            )
            .map_err(|e| AppError::Database(e.to_string()))?;

        let mut rows = stmt
            .query(params![app_type])
            .map_err(|e| AppError::Database(e.to_string()))?;

        if let Some(row) = rows.next().map_err(|e| AppError::Database(e.to_string()))? {
            Ok(Some(
                row.get(0).map_err(|e| AppError::Database(e.to_string()))?,
            ))
        } else {
            Ok(None)
        }
    }

    /// 获取当前激活的供应商 ID
    pub fn get_current_provider(&self, app_type: &str) -> Result<Option<String>, AppError> {
        let conn = lock_conn!(self.conn);
        Self::get_current_provider_on_conn(&conn, app_type)
    }

    /// 根据 ID 获取单个供应商
    pub fn get_provider_by_id(
        &self,
        id: &str,
        app_type: &str,
    ) -> Result<Option<Provider>, AppError> {
        let conn = lock_conn!(self.conn);
        let result = conn.query_row(
            "SELECT name, settings_config, website_url, category, created_at, sort_index, notes, icon, icon_color, meta, in_failover_queue
             FROM providers WHERE id = ?1 AND app_type = ?2",
            params![id, app_type],
            |row| {
                let name: String = row.get(0)?;
                let settings_config_str: String = row.get(1)?;
                let website_url: Option<String> = row.get(2)?;
                let category: Option<String> = row.get(3)?;
                let created_at: Option<i64> = row.get(4)?;
                let sort_index: Option<usize> = row.get(5)?;
                let notes: Option<String> = row.get(6)?;
                let icon: Option<String> = row.get(7)?;
                let icon_color: Option<String> = row.get(8)?;
                let meta_str: String = row.get(9)?;
                let in_failover_queue: bool = row.get(10)?;

                let settings_config = serde_json::from_str(&settings_config_str).unwrap_or(serde_json::Value::Null);
                let meta: ProviderMeta = serde_json::from_str(&meta_str).unwrap_or_default();

                Ok(Provider {
                    id: id.to_string(),
                    name,
                    settings_config,
                    website_url,
                    category,
                    created_at,
                    sort_index,
                    notes,
                    meta: Some(meta),
                    icon,
                    icon_color,
                    in_failover_queue,
                })
            },
        );

        match result {
            Ok(provider) => Ok(Some(provider)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(AppError::Database(e.to_string())),
        }
    }

    /// 仅获取指定 app 下所有 provider 的 id 集合。
    pub fn get_provider_ids(&self, app_type: &str) -> Result<HashSet<String>, AppError> {
        let conn = lock_conn!(self.conn);
        let mut stmt = conn
            .prepare("SELECT id FROM providers WHERE app_type = ?1")
            .map_err(|e| AppError::Database(e.to_string()))?;
        let rows = stmt
            .query_map(params![app_type], |row| row.get::<_, String>(0))
            .map_err(|e| AppError::Database(e.to_string()))?;
        let mut ids = HashSet::new();
        for row in rows {
            ids.insert(row.map_err(|e| AppError::Database(e.to_string()))?);
        }
        Ok(ids)
    }

    /// 判断指定 app 下是否存在非官方种子的供应商。
    pub fn has_non_official_seed_provider(&self, app_type: &str) -> Result<bool, AppError> {
        let conn = lock_conn!(self.conn);
        let mut stmt = conn
            .prepare("SELECT id FROM providers WHERE app_type = ?1")
            .map_err(|e| AppError::Database(e.to_string()))?;
        let mut rows = stmt
            .query(params![app_type])
            .map_err(|e| AppError::Database(e.to_string()))?;
        while let Some(row) = rows.next().map_err(|e| AppError::Database(e.to_string()))? {
            let id: String = row.get(0).map_err(|e| AppError::Database(e.to_string()))?;
            if !is_official_seed_id(&id) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn next_sort_index_for_app(&self, app_type: &str) -> Result<usize, AppError> {
        let conn = lock_conn!(self.conn);
        let max: Option<i64> = conn
            .query_row(
                "SELECT MAX(sort_index) FROM providers WHERE app_type = ?1",
                params![app_type],
                |row| row.get(0),
            )
            .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(max.map(|value| (value + 1) as usize).unwrap_or(0))
    }

    /// 启动时补齐上游官方预设供应商（Claude / Codex / Gemini）。
    pub fn init_default_official_providers(&self) -> Result<usize, AppError> {
        if self
            .get_bool_flag("official_providers_seeded")
            .unwrap_or(false)
        {
            return Ok(0);
        }

        let mut inserted = 0usize;
        let now_ms = chrono::Utc::now().timestamp_millis();

        for seed in OFFICIAL_SEEDS {
            let app_type = seed.app_type.as_str();
            if self.get_provider_by_id(seed.id, app_type)?.is_some() {
                continue;
            }

            let settings_config: serde_json::Value =
                serde_json::from_str(seed.settings_config_json).map_err(|err| {
                    AppError::Database(format!("Seed JSON parse failed for {}: {err}", seed.id))
                })?;

            let mut provider = Provider::with_id(
                seed.id.to_string(),
                seed.name.to_string(),
                settings_config,
                Some(seed.website_url.to_string()),
            );
            provider.category = Some("official".to_string());
            provider.icon = Some(seed.icon.to_string());
            provider.icon_color = Some(seed.icon_color.to_string());
            provider.sort_index = Some(self.next_sort_index_for_app(app_type)?);
            provider.created_at = Some(now_ms);

            self.save_provider(app_type, &provider)?;
            inserted += 1;
            log::info!("✓ Seeded official provider: {} ({})", seed.name, app_type);
        }

        self.set_setting("official_providers_seeded", "true")?;
        Ok(inserted)
    }

    /// 保存供应商（新增或更新）
    ///
    /// 注意：更新模式下不同步 endpoints，因为编辑模式下端点通过单独的 API 管理
    /// （add_custom_endpoint / remove_custom_endpoint），避免覆盖用户的修改。
    pub(crate) fn save_provider_on_tx(
        tx: &Transaction<'_>,
        app_type: &str,
        provider: &Provider,
    ) -> Result<(), AppError> {
        // 处理 meta：取出 endpoints 以便单独处理
        let mut meta_clone = provider.meta.clone().unwrap_or_default();
        let endpoints = std::mem::take(&mut meta_clone.custom_endpoints);

        // 检查是否存在（用于判断新增/更新，以及保留 is_current 和 in_failover_queue）
        let existing: Option<(bool, bool)> = tx
            .query_row(
                "SELECT is_current, in_failover_queue FROM providers WHERE id = ?1 AND app_type = ?2",
                params![provider.id, app_type],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();

        let is_update = existing.is_some();
        let (is_current, in_failover_queue) =
            existing.unwrap_or((false, provider.in_failover_queue));

        if is_update {
            // 更新模式：使用 UPDATE 避免触发 ON DELETE CASCADE
            tx.execute(
                "UPDATE providers SET
                    name = ?1,
                    settings_config = ?2,
                    website_url = ?3,
                    category = ?4,
                    created_at = ?5,
                    sort_index = ?6,
                    notes = ?7,
                    icon = ?8,
                    icon_color = ?9,
                    meta = ?10,
                    is_current = ?11,
                    in_failover_queue = ?12
                WHERE id = ?13 AND app_type = ?14",
                params![
                    provider.name,
                    serde_json::to_string(&provider.settings_config).map_err(|e| {
                        AppError::Database(format!("Failed to serialize settings_config: {e}"))
                    })?,
                    provider.website_url,
                    provider.category,
                    provider.created_at,
                    provider.sort_index,
                    provider.notes,
                    provider.icon,
                    provider.icon_color,
                    serde_json::to_string(&meta_clone).map_err(|e| AppError::Database(format!(
                        "Failed to serialize meta: {e}"
                    )))?,
                    is_current,
                    in_failover_queue,
                    provider.id,
                    app_type,
                ],
            )
            .map_err(|e| AppError::Database(e.to_string()))?;
        } else {
            // 新增模式：使用 INSERT
            tx.execute(
                "INSERT INTO providers (
                    id, app_type, name, settings_config, website_url, category,
                    created_at, sort_index, notes, icon, icon_color, meta, is_current, in_failover_queue
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    provider.id,
                    app_type,
                    provider.name,
                    serde_json::to_string(&provider.settings_config)
                        .map_err(|e| AppError::Database(format!("Failed to serialize settings_config: {e}")))?,
                    provider.website_url,
                    provider.category,
                    provider.created_at,
                    provider.sort_index,
                    provider.notes,
                    provider.icon,
                    provider.icon_color,
                    serde_json::to_string(&meta_clone)
                        .map_err(|e| AppError::Database(format!("Failed to serialize meta: {e}")))?,
                    is_current,
                    in_failover_queue,
                ],
            )
            .map_err(|e| AppError::Database(e.to_string()))?;

            // 只有新增时才同步 endpoints
            for (url, endpoint) in endpoints {
                tx.execute(
                    "INSERT INTO provider_endpoints (provider_id, app_type, url, added_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![provider.id, app_type, url, endpoint.added_at],
                )
                .map_err(|e| AppError::Database(e.to_string()))?;
            }
        }

        Ok(())
    }

    pub fn save_provider(&self, app_type: &str, provider: &Provider) -> Result<(), AppError> {
        let mut conn = lock_conn!(self.conn);
        let tx = conn
            .transaction()
            .map_err(|e| AppError::Database(e.to_string()))?;

        Self::save_provider_on_tx(&tx, app_type, provider)?;

        tx.commit().map_err(|e| AppError::Database(e.to_string()))?;
        if let Ok(app) = app_type.parse::<AppType>() {
            self.advance_route_revision(&app);
        }
        Ok(())
    }

    pub(crate) fn delete_provider_on_conn(
        conn: &Connection,
        app_type: &str,
        id: &str,
    ) -> Result<(), AppError> {
        let (takeover_enabled, auto_failover_enabled, queued_count, deleting_queued): (
            bool,
            bool,
            i64,
            bool,
        ) = conn
            .query_row(
                "SELECT
                     COALESCE((SELECT enabled FROM proxy_config WHERE app_type = ?1), 0),
                     COALESCE((SELECT auto_failover_enabled FROM proxy_config WHERE app_type = ?1), 0),
                     (SELECT COUNT(*) FROM providers WHERE app_type = ?1 AND in_failover_queue = 1),
                     COALESCE((SELECT in_failover_queue FROM providers WHERE app_type = ?1 AND id = ?2), 0)",
                params![app_type, id],
                |row| {
                    Ok((
                        row.get::<_, i32>(0)? != 0,
                        row.get::<_, i32>(1)? != 0,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i32>(3)? != 0,
                    ))
                },
            )
            .map_err(|e| AppError::Database(e.to_string()))?;

        if takeover_enabled && auto_failover_enabled && queued_count == 1 && deleting_queued {
            return Err(AppError::InvalidInput(
                "At least one provider must remain in the failover queue while proxy failover is active.".to_string(),
            ));
        }

        conn.execute(
            "DELETE FROM providers WHERE id = ?1 AND app_type = ?2",
            params![id, app_type],
        )
        .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(())
    }

    /// 删除供应商
    pub fn delete_provider(&self, app_type: &str, id: &str) -> Result<(), AppError> {
        let conn = lock_conn!(self.conn);
        Self::delete_provider_on_conn(&conn, app_type, id)
    }

    pub(crate) fn set_current_provider_on_tx(
        tx: &Transaction<'_>,
        app_type: &str,
        id: &str,
    ) -> Result<(), AppError> {
        // 重置所有为 0
        tx.execute(
            "UPDATE providers SET is_current = 0 WHERE app_type = ?1",
            params![app_type],
        )
        .map_err(|e| AppError::Database(e.to_string()))?;

        // 设置新的当前供应商
        tx.execute(
            "UPDATE providers SET is_current = 1 WHERE id = ?1 AND app_type = ?2",
            params![id, app_type],
        )
        .map_err(|e| AppError::Database(e.to_string()))?;

        Ok(())
    }

    /// 设置当前供应商
    pub fn set_current_provider(&self, app_type: &str, id: &str) -> Result<(), AppError> {
        let mut conn = lock_conn!(self.conn);
        let tx = conn
            .transaction()
            .map_err(|e| AppError::Database(e.to_string()))?;

        Self::set_current_provider_on_tx(&tx, app_type, id)?;

        tx.commit().map_err(|e| AppError::Database(e.to_string()))?;
        if let Ok(app) = app_type.parse::<AppType>() {
            self.advance_route_revision(&app);
        }
        Ok(())
    }

    /// Persist a full `MultiAppConfig` snapshot in a single SQLite transaction,
    /// skipping unchanged rows while optionally preserving `current` provider on specified apps.
    pub fn persist_multi_app_config_preserving_current_providers(
        &self,
        config: &MultiAppConfig,
        preserved_current_apps: &[AppType],
    ) -> Result<(), AppError> {
        let preserved_set = preserved_current_apps
            .iter()
            .map(AppType::as_str)
            .collect::<HashSet<_>>();
        let mut apps_to_advance_revision: Vec<AppType> = Vec::new();

        {
            let mut conn = lock_conn!(self.conn);
            let tx = conn
                .transaction()
                .map_err(|e| AppError::Database(e.to_string()))?;

            for app in [
                AppType::Claude,
                AppType::Codex,
                AppType::Gemini,
                AppType::OpenCode,
                AppType::Hermes,
                AppType::OpenClaw,
                AppType::Agy,
            ] {
                let app_key = app.as_str();
                let manager = config.get_manager(&app);
                let desired_ids = manager
                    .map(|m| m.providers.keys().cloned().collect::<HashSet<_>>())
                    .unwrap_or_default();
                let existing = Self::get_all_providers_on_conn(&tx, app_key)?;
                let mut app_route_changed = false;

                if let Some(m) = manager {
                    for provider in m.providers.values() {
                        let unchanged = existing
                            .get(&provider.id)
                            .is_some_and(|prev| provider_persisted_fields_eq(prev, provider));
                        if !unchanged {
                            Self::save_provider_on_tx(&tx, app_key, provider)?;
                            app_route_changed = true;
                        }
                    }

                    if !preserved_set.contains(app_key) && !m.current.trim().is_empty() {
                        let current_in_db = Self::get_current_provider_on_conn(&tx, app_key)?;
                        if current_in_db.as_deref() != Some(m.current.as_str()) {
                            Self::set_current_provider_on_tx(&tx, app_key, &m.current)?;
                            app_route_changed = true;
                        }
                    }
                }

                for (id, _) in existing.iter() {
                    if !desired_ids.contains(id) {
                        Self::delete_provider_on_conn(&tx, app_key, id)?;
                        app_route_changed = true;
                    }
                }

                if app_route_changed {
                    apps_to_advance_revision.push(app.clone());
                }

                let desired_snippet = config.common_config_snippets.get(&app).cloned();
                let current_snippet = Self::get_config_snippet_on_conn(&tx, app_key)?;
                if current_snippet != desired_snippet {
                    Self::set_config_snippet_on_conn(&tx, app_key, desired_snippet)?;
                }
            }

            let desired_servers = config.mcp.servers.as_ref().cloned().unwrap_or_default();
            let existing_servers = Self::get_all_mcp_servers_on_conn(&tx)?;
            for server in desired_servers.values() {
                let unchanged = existing_servers
                    .get(&server.id)
                    .is_some_and(|existing| mcp_server_eq(existing, server));
                if !unchanged {
                    Self::save_mcp_server_on_conn(&tx, server)?;
                }
            }
            for (id, _) in existing_servers.iter() {
                if !desired_servers.contains_key(id) {
                    Self::delete_mcp_server_on_conn(&tx, id)?;
                }
            }

            tx.commit().map_err(|e| AppError::Database(e.to_string()))?;
        }

        for app in apps_to_advance_revision {
            self.advance_route_revision(&app);
        }

        Ok(())
    }

    /// 更新供应商的 settings_config（仅更新配置，不改变其他字段）
    pub fn update_provider_settings_config(
        &self,
        app_type: &str,
        provider_id: &str,
        settings_config: &serde_json::Value,
    ) -> Result<(), AppError> {
        let conn = lock_conn!(self.conn);
        conn.execute(
            "UPDATE providers SET settings_config = ?1 WHERE id = ?2 AND app_type = ?3",
            params![
                serde_json::to_string(settings_config).map_err(|e| AppError::Database(format!(
                    "Failed to serialize settings_config: {e}"
                )))?,
                provider_id,
                app_type
            ],
        )
        .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(())
    }

    /// Shared Codex launches must not overwrite configuration edits or another
    /// provider's login refresh when they capture credentials on exit.
    pub(crate) fn update_codex_provider_auth(
        &self,
        provider_id: &str,
        auth: &serde_json::Value,
        expected_auth_source: &str,
    ) -> Result<(), AppError> {
        let mut conn = lock_conn!(self.conn);
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| AppError::Database(err.to_string()))?;
        let settings: String = tx
            .query_row(
                "SELECT settings_config FROM providers WHERE id = ?1 AND app_type = 'codex'",
                [provider_id],
                |row| row.get(0),
            )
            .map_err(|err| AppError::Database(err.to_string()))?;
        let settings: serde_json::Value =
            serde_json::from_str(&settings).map_err(|err| AppError::Database(err.to_string()))?;
        let current_auth = settings
            .get("auth")
            .filter(|auth| auth.is_object())
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        if format!("{:x}", Sha256::digest(current_auth.to_string().as_bytes()))
            != expected_auth_source
        {
            return Ok(());
        }
        tx.execute(
            "UPDATE providers SET settings_config = json_set(settings_config, '$.auth', json(?1))
                 WHERE id = ?2 AND app_type = 'codex'",
            params![auth.to_string(), provider_id],
        )
        .map_err(|err| AppError::Database(err.to_string()))?;
        tx.commit()
            .map_err(|err| AppError::Database(err.to_string()))
    }

    /// 添加自定义端点
    pub fn add_custom_endpoint(
        &self,
        app_type: &str,
        provider_id: &str,
        url: &str,
    ) -> Result<(), AppError> {
        let conn = lock_conn!(self.conn);
        let added_at = chrono::Utc::now().timestamp_millis();
        conn.execute(
            "INSERT INTO provider_endpoints (provider_id, app_type, url, added_at) VALUES (?1, ?2, ?3, ?4)",
            params![provider_id, app_type, url, added_at],
        ).map_err(|e| AppError::Database(e.to_string()))?;
        Ok(())
    }

    /// 移除自定义端点
    pub fn remove_custom_endpoint(
        &self,
        app_type: &str,
        provider_id: &str,
        url: &str,
    ) -> Result<(), AppError> {
        let conn = lock_conn!(self.conn);
        conn.execute(
            "DELETE FROM provider_endpoints WHERE provider_id = ?1 AND app_type = ?2 AND url = ?3",
            params![provider_id, app_type, url],
        )
        .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::Database;
    use serde_json::json;

    fn provider(id: &str) -> Provider {
        Provider::with_id(
            id.to_string(),
            id.to_string(),
            json!({"env": {"BASE_URL": "https://example.com"}}),
            None,
        )
    }

    #[test]
    fn delete_provider_rejects_last_failover_queue_entry_while_active() -> Result<(), AppError> {
        let db = Database::memory()?;
        db.save_provider("claude", &provider("current"))?;
        db.save_provider("claude", &provider("queued"))?;
        db.set_current_provider("claude", "current")?;
        db.add_to_failover_queue("claude", "queued")?;
        db.set_proxy_flags_sync("claude", true, true)?;

        let err = db.delete_provider("claude", "queued").unwrap_err();

        assert!(matches!(err, AppError::InvalidInput(_)));
        assert!(db.get_provider_by_id("queued", "claude")?.is_some());
        Ok(())
    }

    #[test]
    fn get_all_providers_batches_endpoints_across_providers() -> Result<(), AppError> {
        let db = Database::memory()?;
        db.save_provider("claude", &provider("p0"))?;
        db.save_provider("claude", &provider("p1"))?;
        db.save_provider("claude", &provider("p2"))?;

        db.add_custom_endpoint("claude", "p1", "https://ep1.example.com")?;
        db.add_custom_endpoint("claude", "p2", "https://ep2b.example.com")?;
        db.add_custom_endpoint("claude", "p2", "https://ep2a.example.com")?;

        let all = db.get_all_providers("claude")?;
        assert_eq!(all.len(), 3);
        assert!(all["p0"].meta.as_ref().unwrap().custom_endpoints.is_empty());
        assert_eq!(all["p1"].meta.as_ref().unwrap().custom_endpoints.len(), 1);
        assert!(all["p1"]
            .meta
            .as_ref()
            .unwrap()
            .custom_endpoints
            .contains_key("https://ep1.example.com"));
        let p2_eps = &all["p2"].meta.as_ref().unwrap().custom_endpoints;
        assert_eq!(p2_eps.len(), 2);
        assert!(p2_eps.contains_key("https://ep2a.example.com"));
        assert!(p2_eps.contains_key("https://ep2b.example.com"));
        Ok(())
    }

    #[test]
    fn persist_multi_app_config_single_tx_skips_unchanged_and_preserves_state(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        db.save_provider("claude", &provider("keep"))?;
        db.save_provider("claude", &provider("remove-me"))?;
        db.set_current_provider("claude", "keep")?;
        db.add_to_failover_queue("claude", "keep")?;
        db.add_custom_endpoint("claude", "keep", "https://kept.example.com")?;

        let mut cfg = MultiAppConfig::default();
        cfg.ensure_app(&AppType::Claude);
        let manager = cfg.get_manager_mut(&AppType::Claude).unwrap();
        let mut keep_updated = provider("keep");
        keep_updated.in_failover_queue = false;
        let mut added = provider("added");
        added.name = "Added Provider".to_string();
        manager.providers.insert("keep".to_string(), keep_updated);
        manager.providers.insert("added".to_string(), added);
        manager.current = "added".to_string();
        cfg.common_config_snippets
            .set(&AppType::Claude, Some("{\"k\":1}".to_string()));

        db.persist_multi_app_config_preserving_current_providers(&cfg, &[AppType::Claude])?;

        // Preserved current provider on AppType::Claude and preserved failover/endpoints on update.
        assert_eq!(
            db.get_current_provider("claude")?.as_deref(),
            Some("keep"),
            "current provider should be preserved for AppType::Claude"
        );
        let reloaded_all = db.get_all_providers("claude")?;
        let reloaded_keep = reloaded_all
            .get("keep")
            .expect("keep provider should exist");
        assert!(reloaded_keep.in_failover_queue);
        assert!(reloaded_keep
            .meta
            .as_ref()
            .unwrap()
            .custom_endpoints
            .contains_key("https://kept.example.com"));
        assert!(reloaded_all.contains_key("added"));
        assert!(!reloaded_all.contains_key("remove-me"));
        assert_eq!(
            db.get_config_snippet("claude")?.as_deref(),
            Some("{\"k\":1}")
        );

        // Second identical persist (with empty preserved list) switches current to "added"
        // and leaves everything else intact cleanly.
        db.persist_multi_app_config_preserving_current_providers(&cfg, &[])?;
        assert_eq!(db.get_current_provider("claude")?.as_deref(), Some("added"));
        Ok(())
    }
}
