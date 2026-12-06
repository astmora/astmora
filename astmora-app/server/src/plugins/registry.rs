use std::{collections::HashSet, sync::Arc};

use futures::future::join_all;

use crate::{
    capability::{blueprint::AgentBlueprint, LoadedPack},
    config::ConfigStore,
    domain::CredentialStore,
    moralink::MoraLinkBridge,
    runtime::Runtime,
};

use super::{
    builtin_moralink::BuiltinMoraLinkPluginManager,
    external::ExternalPluginManager,
    market::PluginMarketManager,
    protocol::{
        AddMarketSourceRequest, PluginMarketResponse, PluginMarketSource, PluginRecord,
        PluginSummaryStats, PluginTone, UpdatePluginConfigRequest, UpsertSkillPluginRequest,
    },
    skill_plugins::SkillPluginManager,
};

#[derive(Clone)]
pub struct PluginRegistry {
    builtin_moralink: BuiltinMoraLinkPluginManager,
    skill: SkillPluginManager,
    external: ExternalPluginManager,
    market: PluginMarketManager,
}

impl PluginRegistry {
    pub fn new(
        credentials: CredentialStore,
        config: ConfigStore,
        runtime: Runtime,
        moralink: MoraLinkBridge,
    ) -> Self {
        let builtin_moralink = BuiltinMoraLinkPluginManager::new(config.clone(), moralink);
        let skill = SkillPluginManager::new(credentials.clone(), config.clone(), runtime.clone());
        let external = ExternalPluginManager::new(credentials, config.clone(), runtime.clone());
        let market = PluginMarketManager::new(config, runtime.clone());
        runtime.register_hook(builtin_moralink.prompt_hook());
        runtime.register_hook(Arc::new(external.prompt_hook()));
        Self {
            builtin_moralink,
            skill,
            external,
            market,
        }
    }

    pub async fn list_all(&self) -> (PluginSummaryStats, Vec<PluginRecord>) {
        let mut records = self.builtin_moralink.list_records().await;
        let mut seen: HashSet<String> = records.iter().map(|r| r.manifest.id.clone()).collect();

        for rec in self.skill.list_records() {
            if seen.insert(rec.manifest.id.clone()) {
                records.push(rec);
            }
        }

        let stored_list = self.external.load_stored();
        let ext_records = join_all(
            stored_list
                .iter()
                .map(|stored| self.external.record_for(stored)),
        )
        .await;
        for rec in ext_records {
            if seen.insert(rec.manifest.id.clone()) {
                records.push(rec);
            }
        }

        let mut summary = PluginSummaryStats {
            total: records.len(),
            ..Default::default()
        };
        for rec in &records {
            if rec.status.enabled {
                summary.enabled += 1;
            }
            if rec.status.enabled && rec.status.tone == PluginTone::Online {
                summary.online += 1;
            }
            summary.attention_total += rec.status.attention_count;
        }
        (summary, records)
    }

    pub async fn get_record(&self, id: &str, include_body: bool) -> Result<PluginRecord, String> {
        if self.builtin_moralink.contains(id) {
            return self.builtin_moralink.get_record(id, include_body).await;
        }
        if let Some(stored) = self.external.load_stored().into_iter().find(|p| p.id == id) {
            return Ok(self.external.record_for(&stored).await);
        }
        self.skill.get_record(id, include_body)
    }

    pub async fn update_config(
        &self,
        id: &str,
        req: UpdatePluginConfigRequest,
    ) -> Result<PluginRecord, String> {
        if self.builtin_moralink.contains(id) {
            return self.builtin_moralink.update_config(id, req).await;
        }
        if self.external.load_stored().iter().any(|p| p.id == id) {
            return self.external.update_config(id, req).await;
        }
        if self.skill.contains(id) {
            return self.skill.update_config(id, req);
        }
        Err(format!("未找到插件 `{id}`"))
    }

    pub fn upsert_skill_plugin(&self, req: UpsertSkillPluginRequest) -> Result<PluginRecord, String> {
        let trimmed = req.id.trim();
        if self.builtin_moralink.contains(trimmed) {
            return Err(format!("内置官方插件 `{trimmed}` 不支持被自定义覆盖"));
        }
        self.skill.upsert_skill_plugin(req)
    }

    pub fn remove_plugin(&self, id: &str) -> Result<(), String> {
        if self.builtin_moralink.contains(id) {
            return self.builtin_moralink.remove(id);
        }
        if self.external.load_stored().iter().any(|p| p.id == id) {
            return self.external.remove(id);
        }
        self.skill.remove(id)
    }

    pub async fn register_external(&self, base_url: &str) -> Result<PluginRecord, String> {
        self.external.register_from_url(base_url).await
    }

    pub async fn refresh_external(&self, id: &str) -> Result<PluginRecord, String> {
        self.external.refresh(id).await
    }

    pub fn remove_external(&self, id: &str) -> Result<(), String> {
        self.external.remove(id)
    }

    pub async fn list_market(&self) -> PluginMarketResponse {
        self.market.list_market().await
    }

    pub async fn sync_market(&self) -> PluginMarketResponse {
        self.market.sync_sources().await
    }

    pub fn add_market_source(
        &self,
        req: AddMarketSourceRequest,
    ) -> Result<Vec<PluginMarketSource>, String> {
        self.market.add_source(req)
    }

    pub fn remove_market_source(&self, id: &str) -> Result<Vec<PluginMarketSource>, String> {
        self.market.remove_source(id)
    }

    pub async fn install_market_plugin(
        &self,
        source_id: Option<&str>,
        plugin_id: &str,
    ) -> Result<PluginRecord, String> {
        self.market.install_plugin(source_id, plugin_id).await?;
        self.skill.get_record(plugin_id, true)
    }

    pub async fn install_market_sop(
        &self,
        source_id: Option<&str>,
        sop_id: &str,
    ) -> Result<(LoadedPack, Vec<String>), String> {
        self.market.install_sop(source_id, sop_id).await
    }

    pub async fn install_market_blueprint(
        &self,
        source_id: Option<&str>,
        blueprint_id: &str,
    ) -> Result<(AgentBlueprint, Vec<String>, Vec<String>), String> {
        self.market.install_blueprint(source_id, blueprint_id).await
    }
}
