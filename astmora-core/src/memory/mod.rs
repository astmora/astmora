pub mod embed;
pub mod relations;
pub mod rerank;
pub mod store;
pub mod temporal;
pub mod vault;
pub mod vec_index;

pub use embed::{
    cosine_similarity, decode_vec_f32_le, encode_vec_f32_le, l2_normalize,
    normalize_embed_model_key, MemoryEmbedder,
};
pub use relations::{extract_memory_triples, extract_query_anchors, MemoryTriple};
pub use rerank::{apply_rerank_scores, MemoryReranker};
pub use store::{
    MemoryConsolidationCandidate, MemoryConsolidationReport, MemoryDistillWatermark,
    MemoryHotBudget, MemoryKind, MemoryMaintenanceReport, MemoryRecord, MemoryScope, MemoryStats,
    MemoryStore, MemoryTier, MemoryWriteOptions, SimilarMemoryHint,
};
pub use temporal::{
    contextualize_recall_query, detect_user_correction_intent, parse_temporal_query,
    strip_injected_memory_blocks, TemporalFilter,
};
pub use vault::{
    ensure_git_info_exclude_astmora, extract_hot_markdown, infer_scope_from_rel_path,
    memory_vault_dir, normalize_memory_tags, render_scope_markdown, scope_vault_rel_path,
    scope_vault_rel_path_in, MemoryVaultFile, MemoryVaultSyncReport, ParsedVaultMemory,
};
pub use vec_index::{
    cosine_similarity_f32_le_bytes, dot_f32_unrolled, sqlite_data_version, VectorSlab,
    SQ8_DIM_THRESHOLD,
};
