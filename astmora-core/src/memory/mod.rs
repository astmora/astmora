pub mod embed;
pub mod store;
pub mod vault;

pub use embed::{
    cosine_similarity, decode_vec_f32_le, encode_vec_f32_le, l2_normalize, MemoryEmbedder,
};
pub use store::{
    MemoryDistillWatermark, MemoryHotBudget, MemoryKind, MemoryMaintenanceReport, MemoryRecord,
    MemoryScope, MemoryStats, MemoryStore, MemoryTier, MemoryWriteOptions, SimilarMemoryHint,
};
pub use vault::{
    extract_hot_markdown, infer_scope_from_rel_path, memory_vault_dir, normalize_memory_tags,
    render_scope_markdown, scope_vault_rel_path, MemoryVaultFile, MemoryVaultSyncReport,
    ParsedVaultMemory,
};
