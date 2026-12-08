use std::collections::HashMap;

/// Dimension threshold above which vectors are stored as symmetric SQ8 (`i8`) slabs in RAM
/// (4x smaller memory footprint and ~3-4x faster scan bandwidth) with exact `f32` second-stage
/// reranking on the coarse top-K candidates.
pub const SQ8_DIM_THRESHOLD: usize = 512;

/// 8-way unrolled inner product over equal-length L2-normalized `f32` slices.
/// Auto-vectorizes cleanly under `--release` (AVX2 / SSE / NEON) with zero allocations.
#[inline]
pub fn dot_f32_unrolled(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len();
    if n == 0 || n != b.len() {
        return 0.0;
    }
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;
    let mut s4 = 0.0_f32;
    let mut s5 = 0.0_f32;
    let mut s6 = 0.0_f32;
    let mut s7 = 0.0_f32;

    let chunks = n / 8;
    let mut i = 0;
    for _ in 0..chunks {
        s0 += a[i] * b[i];
        s1 += a[i + 1] * b[i + 1];
        s2 += a[i + 2] * b[i + 2];
        s3 += a[i + 3] * b[i + 3];
        s4 += a[i + 4] * b[i + 4];
        s5 += a[i + 5] * b[i + 5];
        s6 += a[i + 6] * b[i + 6];
        s7 += a[i + 7] * b[i + 7];
        i += 8;
    }
    let mut tail = 0.0_f32;
    while i < n {
        tail += a[i] * b[i];
        i += 1;
    }
    let dot = ((s0 + s1) + (s2 + s3)) + ((s4 + s5) + (s6 + s7)) + tail;
    if dot.is_finite() {
        dot
    } else {
        0.0
    }
}

/// Zero-allocation cosine similarity between an L2-normalized `f32` query slice and a
/// little-endian packed `f32` SQLite BLOB. Eliminates per-row `Vec<f32>` heap allocations.
#[inline]
pub fn cosine_similarity_f32_le_bytes(query: &[f32], blob: &[u8]) -> f32 {
    let n = query.len();
    if n == 0 || blob.len() != n * 4 {
        return 0.0;
    }
    let mut s0 = 0.0_f32;
    let mut s1 = 0.0_f32;
    let mut s2 = 0.0_f32;
    let mut s3 = 0.0_f32;

    let chunks = n / 4;
    let mut qi = 0;
    let mut bi = 0;
    for _ in 0..chunks {
        let v0 = f32::from_le_bytes([blob[bi], blob[bi + 1], blob[bi + 2], blob[bi + 3]]);
        let v1 = f32::from_le_bytes([blob[bi + 4], blob[bi + 5], blob[bi + 6], blob[bi + 7]]);
        let v2 = f32::from_le_bytes([blob[bi + 8], blob[bi + 9], blob[bi + 10], blob[bi + 11]]);
        let v3 = f32::from_le_bytes([blob[bi + 12], blob[bi + 13], blob[bi + 14], blob[bi + 15]]);
        s0 += query[qi] * v0;
        s1 += query[qi + 1] * v1;
        s2 += query[qi + 2] * v2;
        s3 += query[qi + 3] * v3;
        qi += 4;
        bi += 16;
    }
    let mut tail = 0.0_f32;
    while qi < n {
        let v = f32::from_le_bytes([blob[bi], blob[bi + 1], blob[bi + 2], blob[bi + 3]]);
        tail += query[qi] * v;
        qi += 1;
        bi += 4;
    }
    let dot = (s0 + s1) + (s2 + s3) + tail;
    if dot.is_finite() {
        dot
    } else {
        0.0
    }
}

/// Quantize an `f32` vector into symmetric `i8` (`[-127, 127]`) returning `(scale, quantized)`.
/// Reconstructed element `i` is `quantized[i] as f32 * scale`.
#[inline]
pub fn quantize_sq8(vec: &[f32], dst: &mut Vec<i8>) -> f32 {
    let mut max_abs = 0.0_f32;
    for &v in vec {
        let a = v.abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    if !max_abs.is_finite() || max_abs <= 1e-12 {
        dst.resize(dst.len() + vec.len(), 0);
        return 0.0;
    }
    let scale = max_abs / 127.0_f32;
    let inv = 127.0_f32 / max_abs;
    dst.reserve(vec.len());
    for &v in vec {
        let q = (v * inv).round().clamp(-127.0, 127.0) as i8;
        dst.push(q);
    }
    scale
}

/// Quantize a little-endian packed `f32` BLOB directly into `dst: &mut Vec<i8>` with zero
/// intermediate `Vec<f32>` allocation.
#[inline]
pub fn quantize_sq8_from_le_bytes(blob: &[u8], dim: usize, dst: &mut Vec<i8>) -> f32 {
    if dim == 0 || blob.len() != dim * 4 {
        return 0.0;
    }
    let mut max_abs = 0.0_f32;
    for chunk in blob.chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let a = v.abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    if !max_abs.is_finite() || max_abs <= 1e-12 {
        dst.resize(dst.len() + dim, 0);
        return 0.0;
    }
    let scale = max_abs / 127.0_f32;
    let inv = 127.0_f32 / max_abs;
    dst.reserve(dim);
    for chunk in blob.chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let q = (v * inv).round().clamp(-127.0, 127.0) as i8;
        dst.push(q);
    }
    scale
}

/// 16-way unrolled `i8 x i8 -> i32` dot product.
/// LLVM auto-vectorizes this loop cleanly into SIMD integer MAC instructions.
#[inline]
pub fn dot_i8_unrolled(a: &[i8], b: &[i8]) -> i32 {
    let n = a.len();
    debug_assert_eq!(n, b.len());
    let mut s0 = 0_i32;
    let mut s1 = 0_i32;
    let mut s2 = 0_i32;
    let mut s3 = 0_i32;
    let mut s4 = 0_i32;
    let mut s5 = 0_i32;
    let mut s6 = 0_i32;
    let mut s7 = 0_i32;

    let chunks = n / 8;
    let mut i = 0;
    for _ in 0..chunks {
        s0 += (a[i] as i32) * (b[i] as i32);
        s1 += (a[i + 1] as i32) * (b[i + 1] as i32);
        s2 += (a[i + 2] as i32) * (b[i + 2] as i32);
        s3 += (a[i + 3] as i32) * (b[i + 3] as i32);
        s4 += (a[i + 4] as i32) * (b[i + 4] as i32);
        s5 += (a[i + 5] as i32) * (b[i + 5] as i32);
        s6 += (a[i + 6] as i32) * (b[i + 6] as i32);
        s7 += (a[i + 7] as i32) * (b[i + 7] as i32);
        i += 8;
    }
    let mut tail = 0_i32;
    while i < n {
        tail += (a[i] as i32) * (b[i] as i32);
        i += 1;
    }
    ((s0 + s1) + (s2 + s3)) + ((s4 + s5) + (s6 + s7)) + tail
}

/// Contiguous storage mode inside a `VectorSlab`:
/// - `F32`: exact contiguous floats (used for `dim <= 512`).
/// - `Sq8`: 4x-compressed symmetric int8 slab + per-vector scale (used for `dim > 512`, e.g. 2560d).
enum SlabStorage {
    F32 { data: Vec<f32> },
    Sq8 { data: Vec<i8>, scales: Vec<f32> },
}

/// Contiguous, metadata-filterable in-memory vector slab index for a single `(dim)` cohort.
///
/// Key properties:
/// - **Zero recency truncation**: scans 100% of active vectors matching the metadata predicate
///   (scope / tier / collection / path prefix) in contiguous cache-friendly memory.
/// - **4x RAM reduction for 2560-dim embeddings**: automatically uses SQ8 coarse slabs when
///   `dim > SQ8_DIM_THRESHOLD`, paired with caller exact-`f32` reranking on top-K candidates.
/// - **O(1) incremental upsert & swap-remove deletion** without rebuilding the slab.
pub struct VectorSlab<M> {
    dim: usize,
    storage: SlabStorage,
    ids: Vec<String>,
    metas: Vec<M>,
    id_to_slot: HashMap<String, usize>,
}

impl<M> VectorSlab<M> {
    pub fn new(dim: usize) -> Self {
        let storage = if dim > SQ8_DIM_THRESHOLD {
            SlabStorage::Sq8 {
                data: Vec::new(),
                scales: Vec::new(),
            }
        } else {
            SlabStorage::F32 { data: Vec::new() }
        };
        Self {
            dim,
            storage,
            ids: Vec::new(),
            metas: Vec::new(),
            id_to_slot: HashMap::new(),
        }
    }

    pub fn with_capacity(dim: usize, cap: usize) -> Self {
        let storage = if dim > SQ8_DIM_THRESHOLD {
            SlabStorage::Sq8 {
                data: Vec::with_capacity(cap.saturating_mul(dim)),
                scales: Vec::with_capacity(cap),
            }
        } else {
            SlabStorage::F32 {
                data: Vec::with_capacity(cap.saturating_mul(dim)),
            }
        };
        Self {
            dim,
            storage,
            ids: Vec::with_capacity(cap),
            metas: Vec::with_capacity(cap),
            id_to_slot: HashMap::with_capacity(cap),
        }
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn is_sq8(&self) -> bool {
        matches!(self.storage, SlabStorage::Sq8 { .. })
    }

    /// Insert or replace a vector from a slice of `f32`.
    pub fn upsert_f32(&mut self, id: String, meta: M, vec: &[f32]) {
        if self.dim == 0 || vec.len() != self.dim {
            return;
        }
        if let Some(&slot) = self.id_to_slot.get(&id) {
            self.metas[slot] = meta;
            let start = slot * self.dim;
            match &mut self.storage {
                SlabStorage::F32 { data } => {
                    data[start..start + self.dim].copy_from_slice(vec);
                }
                SlabStorage::Sq8 { data, scales } => {
                    let mut tmp = Vec::with_capacity(self.dim);
                    let scale = quantize_sq8(vec, &mut tmp);
                    data[start..start + self.dim].copy_from_slice(&tmp);
                    scales[slot] = scale;
                }
            }
            return;
        }
        let slot = self.ids.len();
        match &mut self.storage {
            SlabStorage::F32 { data } => {
                data.extend_from_slice(vec);
            }
            SlabStorage::Sq8 { data, scales } => {
                let scale = quantize_sq8(vec, data);
                scales.push(scale);
            }
        }
        self.id_to_slot.insert(id.clone(), slot);
        self.ids.push(id);
        self.metas.push(meta);
    }

    /// Insert or replace a vector directly from a little-endian `f32` SQLite BLOB with zero
    /// intermediate `Vec<f32>` allocation.
    pub fn upsert_le_bytes(&mut self, id: String, meta: M, blob: &[u8]) {
        if self.dim == 0 || blob.len() != self.dim * 4 {
            return;
        }
        if let Some(&slot) = self.id_to_slot.get(&id) {
            self.metas[slot] = meta;
            let start = slot * self.dim;
            match &mut self.storage {
                SlabStorage::F32 { data } => {
                    for (dst, chunk) in data[start..start + self.dim]
                        .iter_mut()
                        .zip(blob.chunks_exact(4))
                    {
                        *dst = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    }
                }
                SlabStorage::Sq8 { data, scales } => {
                    let mut tmp = Vec::with_capacity(self.dim);
                    let scale = quantize_sq8_from_le_bytes(blob, self.dim, &mut tmp);
                    data[start..start + self.dim].copy_from_slice(&tmp);
                    scales[slot] = scale;
                }
            }
            return;
        }
        let slot = self.ids.len();
        match &mut self.storage {
            SlabStorage::F32 { data } => {
                data.reserve(self.dim);
                for chunk in blob.chunks_exact(4) {
                    data.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
            }
            SlabStorage::Sq8 { data, scales } => {
                let scale = quantize_sq8_from_le_bytes(blob, self.dim, data);
                scales.push(scale);
            }
        }
        self.id_to_slot.insert(id.clone(), slot);
        self.ids.push(id);
        self.metas.push(meta);
    }

    /// Update metadata only for an existing entry (returns true if present).
    pub fn update_meta<F>(&mut self, id: &str, f: F) -> bool
    where
        F: FnOnce(&mut M),
    {
        if let Some(&slot) = self.id_to_slot.get(id) {
            f(&mut self.metas[slot]);
            true
        } else {
            false
        }
    }

    /// O(1) swap-remove an entry by ID.
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(slot) = self.id_to_slot.remove(id) else {
            return false;
        };
        let last = self.ids.len() - 1;
        let dim = self.dim;
        if slot != last {
            self.ids.swap_remove(slot);
            self.metas.swap_remove(slot);
            let moved_id = self.ids[slot].clone();
            self.id_to_slot.insert(moved_id, slot);
            match &mut self.storage {
                SlabStorage::F32 { data } => {
                    let src_start = last * dim;
                    let dst_start = slot * dim;
                    data.copy_within(src_start..src_start + dim, dst_start);
                    data.truncate(last * dim);
                }
                SlabStorage::Sq8 { data, scales } => {
                    let src_start = last * dim;
                    let dst_start = slot * dim;
                    data.copy_within(src_start..src_start + dim, dst_start);
                    data.truncate(last * dim);
                    scales.swap_remove(slot);
                }
            }
        } else {
            self.ids.pop();
            self.metas.pop();
            match &mut self.storage {
                SlabStorage::F32 { data } => data.truncate(last * dim),
                SlabStorage::Sq8 { data, scales } => {
                    data.truncate(last * dim);
                    scales.pop();
                }
            }
        }
        true
    }

    /// Remove all entries matching predicate `pred`.
    pub fn retain<F>(&mut self, mut pred: F)
    where
        F: FnMut(&str, &M) -> bool,
    {
        let mut i = 0;
        while i < self.ids.len() {
            if pred(&self.ids[i], &self.metas[i]) {
                i += 1;
            } else {
                let id = self.ids[i].clone();
                self.remove(&id);
            }
        }
    }

    /// Search all entries satisfying `filter(&meta)` and return up to `top_k` `(id, approx_or_exact_cosine)`
    /// pairs sorted descending by similarity, keeping only items with `score >= min_score`.
    ///
    /// Note: when `self.is_sq8()` is true, scores are approximate (~0.001 RMSE). Callers should
    /// pass a slightly relaxed `min_score` (e.g. `threshold - 0.03`) and larger `top_k` (e.g.
    /// `(limit * 6).clamp(32, 96)`), then exact-rerank via `cosine_similarity_f32_le_bytes`.
    pub fn search_filtered<F>(
        &self,
        query: &[f32],
        top_k: usize,
        min_score: f32,
        mut filter: F,
    ) -> Vec<(String, f32)>
    where
        F: FnMut(&M) -> bool,
    {
        if self.ids.is_empty() || self.dim == 0 || query.len() != self.dim || top_k == 0 {
            return Vec::new();
        }
        let dim = self.dim;
        // Maintain a small sorted top-k buffer (min-score threshold prunes non-competitive entries
        // quickly without building an O(N) Vec of Strings).
        let mut top: Vec<(usize, f32)> = Vec::with_capacity(top_k.min(256) + 1);
        let mut floor = min_score;

        match &self.storage {
            SlabStorage::F32 { data } => {
                for (slot, meta) in self.metas.iter().enumerate() {
                    if !filter(meta) {
                        continue;
                    }
                    let start = slot * dim;
                    let sim = dot_f32_unrolled(query, &data[start..start + dim]);
                    if sim >= floor {
                        insert_top_k(&mut top, top_k, slot, sim, &mut floor);
                    }
                }
            }
            SlabStorage::Sq8 { data, scales } => {
                let mut q_i8 = Vec::with_capacity(dim);
                let q_scale = quantize_sq8(query, &mut q_i8);
                if q_scale == 0.0 {
                    return Vec::new();
                }
                for (slot, meta) in self.metas.iter().enumerate() {
                    if !filter(meta) {
                        continue;
                    }
                    let v_scale = scales[slot];
                    if v_scale == 0.0 {
                        continue;
                    }
                    let start = slot * dim;
                    let dot = dot_i8_unrolled(&q_i8, &data[start..start + dim]);
                    let sim = (dot as f32) * (q_scale * v_scale);
                    if sim >= floor {
                        insert_top_k(&mut top, top_k, slot, sim, &mut floor);
                    }
                }
            }
        }

        top.sort_by(|a, b| b.1.total_cmp(&a.1));
        top.into_iter()
            .map(|(slot, sim)| (self.ids[slot].clone(), sim))
            .collect()
    }
}

#[inline]
fn insert_top_k(
    top: &mut Vec<(usize, f32)>,
    top_k: usize,
    slot: usize,
    sim: f32,
    floor: &mut f32,
) {
    if top.len() < top_k {
        top.push((slot, sim));
        if top.len() == top_k {
            // Find current minimum to tighten floor
            let mut min_val = f32::INFINITY;
            for &(_, s) in top.iter() {
                if s < min_val {
                    min_val = s;
                }
            }
            if min_val > *floor {
                *floor = min_val;
            }
        }
        return;
    }
    // Find current minimum element and replace it.
    let mut min_idx = 0usize;
    let mut min_val = top[0].1;
    for (idx, &(_, s)) in top.iter().enumerate().skip(1) {
        if s < min_val {
            min_val = s;
            min_idx = idx;
        }
    }
    if sim > min_val {
        top[min_idx] = (slot, sim);
        let mut next_min = top[0].1;
        for &(_, s) in top.iter().skip(1) {
            if s < next_min {
                next_min = s;
            }
        }
        if next_min > *floor {
            *floor = next_min;
        }
    }
}

/// Read SQLite's lightweight `PRAGMA data_version` (~2us) to detect modifications made by external
/// connections/processes so cached in-memory slabs never go stale.
pub fn sqlite_data_version(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::embed::{encode_vec_f32_le, l2_normalize};

    #[test]
    fn sq8_slab_matches_exact_f32_top_k_on_2560d() {
        let dim = 2560usize;
        let mut slab: VectorSlab<String> = VectorSlab::with_capacity(dim, 200);
        assert!(slab.is_sq8());

        // Deterministic pseudo-random dense normalized vectors + 1 exact target.
        let mut rng: u64 = 0x1234_5678_9abc_def0;
        let mut next_f32 = || -> f32 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let bits = ((rng >> 32) as u32) as f32 / (u32::MAX as f32);
            bits * 2.0 - 1.0
        };

        let mut query = vec![0.0_f32; dim];
        for v in &mut query {
            *v = next_f32();
        }
        l2_normalize(&mut query);

        let mut exact_scores = Vec::new();
        for i in 0..200 {
            let mut v = vec![0.0_f32; dim];
            if i == 137 {
                // Strong semantic match (~0.85 cosine)
                for j in 0..dim {
                    v[j] = query[j] * 0.85 + next_f32() * 0.01;
                }
            } else {
                for x in &mut v {
                    *x = next_f32();
                }
            }
            l2_normalize(&mut v);
            let exact = dot_f32_unrolled(&query, &v);
            let bytes = encode_vec_f32_le(&v);
            assert!((cosine_similarity_f32_le_bytes(&query, &bytes) - exact).abs() < 1e-5);
            slab.upsert_le_bytes(format!("id_{i}"), format!("scope_{}", i % 3), &bytes);
            exact_scores.push((format!("id_{i}"), exact));
        }

        let res = slab.search_filtered(&query, 5, 0.2, |_| true);
        assert_eq!(res[0].0, "id_137");
        let true_sim = exact_scores[137].1;
        assert!(
            (res[0].1 - true_sim).abs() < 0.015,
            "SQ8 error too high: approx={} exact={}",
            res[0].1,
            true_sim
        );

        // Metadata filtering works cleanly
        let filtered = slab.search_filtered(&query, 5, 0.2, |s| s == "scope_0");
        assert!(filtered.iter().all(|(id, _)| id != "id_137")); // 137 % 3 == 2

        // Swap-remove keeps remaining entries AND id_to_slot map intact (including moved last element).
        assert!(slab.remove("id_137"));
        assert!(!slab.remove("id_137"));
        assert_eq!(slab.len(), 199);
        assert!(slab.remove("id_199")); // previously swapped into slot 137!
        assert_eq!(slab.len(), 198);
        let after = slab.search_filtered(&query, 5, 0.5, |_| true);
        assert!(after.is_empty());

        // Retain removes matching subset cleanly without corrupting slots.
        slab.retain(|_, scope| scope != "scope_1");
        assert!(slab.len() < 198);
        for (id, slot) in &slab.id_to_slot {
            assert_eq!(&slab.ids[*slot], id);
        }
    }
}
