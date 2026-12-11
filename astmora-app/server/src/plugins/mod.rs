pub mod builtin_moralink;
pub mod builtin_wecom;
pub mod data_store;
pub mod external;
pub mod market;
pub mod protocol;
pub mod registry;
pub mod skill_plugins;

pub use builtin_moralink::{
    BuiltinMoraLinkKind, BuiltinMoraLinkPluginManager, BUILTIN_MORALINK_PROMPT_HOOK_ID,
    CONFIG_KEY_MORALINK_DEVICE_ENABLED, CONFIG_KEY_MORALINK_OPS_ENABLED, PLUGIN_ID_MORALINK_DEVICE,
    PLUGIN_ID_MORALINK_OPS,
};
pub use builtin_wecom::{BuiltinWeComPluginManager, PLUGIN_ID_WECOM_AIBOT};
pub use data_store::{PluginDataError, PluginDataStore, PluginKvEntry};
pub use external::{
    ExternalPluginManager, StoredExternalPlugin, CONFIG_KEY_EXTERNAL_PLUGINS_JSON,
    EXTERNAL_PLUGINS_PROMPT_HOOK_ID,
};
pub use market::{PluginMarketManager, CONFIG_KEY_PLUGIN_MARKET_SOURCES_JSON};
pub use protocol::{
    AddMarketSourceRequest, ExternalServiceManifest, InstallMarketItemRequest,
    MarketBlueprintEntry, MarketPluginEntry, PluginBadge, PluginBadgeTone, PluginCapability,
    PluginConfigField, PluginExternalLink, PluginFieldOption, PluginFieldType, PluginManifest,
    PluginMarketResponse, PluginMarketSource, PluginRecord, PluginStatusSnapshot,
    PluginSummaryStats, PluginTone, UpdatePluginConfigRequest, UpsertSkillPluginRequest,
    PLUGIN_PROTOCOL_SCHEMA_VERSION,
};
pub use registry::PluginRegistry;
pub use skill_plugins::{
    BundledPluginUi, MarketInstalledMeta, SkillPluginManager, CONFIG_KEY_DISABLED_PLUGINS_JSON,
    CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON,
};
