use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use aes_gcm::{
    aead::{rand_core::RngCore, Aead, KeyInit, OsRng, Payload},
    Aes256Gcm, Nonce,
};
use astmora_mesh::{
    alpn::PeerAuthInfo,
    observe_connection_path,
    proto::{GroupEventView, GroupMemberView, GroupMention},
    Connection, GroupVoiceConnectionHandler, PathKind,
};
use base64::{
    engine::general_purpose::{
        STANDARD as B64_STD, STANDARD_NO_PAD as B64_STD_NO_PAD, URL_SAFE as B64_URL_PAD,
        URL_SAFE_NO_PAD as B64_URL,
    },
    Engine as _,
};
use axum::body::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::{
    bus::{
        AttentionBus, NewVoiceCall, VoiceCallKind, VoiceCallStatus, VoiceCallUrgency,
        DEFAULT_CALL_TIMEOUT_SECS,
    },
    groups::{GroupManager, EVENT_VOICE_CALL_RECORD, EVENT_VOICE_CALL_SIGNAL},
    local_groups::is_local_group_id,
    mesh::MeshManager,
};

pub const GROUP_VOICE_SAMPLE_RATE: u32 = 16_000;
pub const GROUP_VOICE_FRAME_MS: u32 = 20;
pub const GROUP_VOICE_FRAME_SAMPLES: usize = 320;
pub const MAX_GROUP_VOICE_PARTICIPANTS: usize = 9;

const PACKET_MAGIC: [u8; 2] = *b"AV";
const PACKET_VERSION: u8 = 1;
const PACKET_HEADER_LEN: usize = 32;
const CODEC_PCM16: u8 = 0;
const CODEC_IMA_ADPCM: u8 = 1;
const CODEC_E2EE_FLAG: u8 = 0x80;
/// Indicates a fresh CSPRNG 12-byte AES-GCM nonce is prepended to the encrypted payload
/// (prevents cross-speaker `(key, seq)` nonce reuse while retaining backward-compatible decode).
const CODEC_RANDOM_NONCE_FLAG: u8 = 0x40;
const VOICE_NONCE_LEN: usize = 12;
const MAX_JITTER_FRAMES: usize = 6;
const MAX_CONTROL_FRAME_BYTES: usize = 16 * 1024;
const SPEAKING_RMS_THRESHOLD: f32 = 0.025;
const SPEAKING_HOLD_MS: u64 = 450;

pub const SCREEN_FRAME_MAGIC: [u8; 4] = *b"AVSC";
pub const SCREEN_FRAME_VERSION: u8 = 1;
pub const SCREEN_FRAME_HEADER_LEN: usize = 16;
pub const SCREEN_CODEC_H264: u8 = 1;
pub const SCREEN_CODEC_JPEG: u8 = 2;
pub const SCREEN_FLAG_KEYFRAME: u8 = 0x01;
pub const MAX_SCREEN_FRAME_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenVideoHeader {
    pub codec: u8,
    pub is_keyframe: bool,
    pub width: u16,
    pub height: u16,
    pub seq: u32,
}

pub fn parse_screen_video_header(raw: &[u8]) -> Option<ScreenVideoHeader> {
    if raw.len() <= SCREEN_FRAME_HEADER_LEN || raw.len() > MAX_SCREEN_FRAME_BYTES {
        return None;
    }
    if raw[0..4] != SCREEN_FRAME_MAGIC || raw[4] != SCREEN_FRAME_VERSION {
        return None;
    }
    let codec = raw[5];
    if codec != SCREEN_CODEC_H264 && codec != SCREEN_CODEC_JPEG {
        return None;
    }
    let flags = raw[6];
    let width = u16::from_be_bytes([raw[8], raw[9]]);
    let height = u16::from_be_bytes([raw[10], raw[11]]);
    if width == 0 || height == 0 {
        return None;
    }
    let seq = u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
    Some(ScreenVideoHeader {
        codec,
        is_keyframe: (flags & SCREEN_FLAG_KEYFRAME) != 0 || codec == SCREEN_CODEC_JPEG,
        width,
        height,
        seq,
    })
}

pub fn is_screen_video_frame(raw: &[u8]) -> bool {
    parse_screen_video_header(raw).is_some()
}

fn random_gcm_nonce() -> [u8; 12] {
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    nonce_bytes
}

fn encrypt_screen_wire_frame(
    raw_avsc: &[u8],
    room_hash: &[u8; 16],
    e2ee_key: Option<&[u8; 32]>,
    _wire_seq: u32,
) -> Result<Vec<u8>, String> {
    let Some(key) = e2ee_key else {
        return Ok(raw_avsc.to_vec());
    };
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| format!("invalid group key: {e}"))?;
    let nonce_bytes = random_gcm_nonce();
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(
            nonce,
            Payload {
                msg: raw_avsc,
                aad: room_hash,
            },
        )
        .map_err(|e| format!("encrypt screen frame failed: {e}"))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn decrypt_screen_wire_frame(
    wire: &[u8],
    room_hash: &[u8; 16],
    encrypted: bool,
    e2ee_key: Option<&[u8; 32]>,
) -> Result<Vec<u8>, String> {
    if !encrypted {
        return Ok(wire.to_vec());
    }
    if wire.len() <= 12 {
        return Err("encrypted screen frame too short".into());
    }
    let key = e2ee_key.ok_or_else(|| "missing group e2ee key for screen frame".to_owned())?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| format!("invalid group key: {e}"))?;
    let nonce = Nonce::from_slice(&wire[0..12]);
    cipher
        .decrypt(
            nonce,
            Payload {
                msg: &wire[12..],
                aad: room_hash,
            },
        )
        .map_err(|_| "decrypt screen frame failed".to_owned())
}

// ---------------------------------------------------------------------------
// Pure-Rust IMA-ADPCM 16kHz 4-bit codec (zero external C deps, 4:1 ratio,
// packet-loss resilient because every 20ms frame carries its own state header).
// ---------------------------------------------------------------------------

const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

pub fn encode_ima_adpcm(pcm: &[i16]) -> Vec<u8> {
    if pcm.is_empty() {
        return Vec::new();
    }
    let mut predictor: i32 = pcm[0] as i32;
    let mut step_index: i32 = 0;
    // Pick a sensible initial step_index from the first delta to reduce startup transient.
    if pcm.len() > 1 {
        let first_diff = (pcm[1] as i32 - predictor).abs();
        while step_index < 88 && IMA_STEP_TABLE[step_index as usize] < first_diff {
            step_index += 1;
        }
    }
    let remaining = pcm.len() - 1;
    let mut out = Vec::with_capacity(4 + remaining.div_ceil(2));
    out.extend_from_slice(&(predictor as i16).to_le_bytes());
    out.push(step_index as u8);
    out.push(0u8);

    let mut cur_byte: u8 = 0;
    let mut low_nibble = true;
    for &sample in &pcm[1..] {
        let step = IMA_STEP_TABLE[step_index as usize];
        let mut diff = sample as i32 - predictor;
        let mut nibble: u8 = 0;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            nibble |= 4;
            diff -= step;
            vpdiff += step;
        }
        if diff >= (step >> 1) {
            nibble |= 2;
            diff -= step >> 1;
            vpdiff += step >> 1;
        }
        if diff >= (step >> 2) {
            nibble |= 1;
            vpdiff += step >> 2;
        }
        if (nibble & 8) != 0 {
            predictor -= vpdiff;
        } else {
            predictor += vpdiff;
        }
        predictor = predictor.clamp(-32768, 32767);
        step_index = (step_index + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88);

        if low_nibble {
            cur_byte = nibble & 0x0F;
            low_nibble = false;
        } else {
            cur_byte |= (nibble & 0x0F) << 4;
            out.push(cur_byte);
            low_nibble = true;
        }
    }
    if !low_nibble {
        out.push(cur_byte);
    }
    out
}

pub fn decode_ima_adpcm(encoded: &[u8], expected_samples: usize) -> Vec<i16> {
    if encoded.len() < 4 || expected_samples == 0 {
        return vec![0i16; expected_samples];
    }
    let mut predictor = i16::from_le_bytes([encoded[0], encoded[1]]) as i32;
    let mut step_index = (encoded[2] as i32).clamp(0, 88);
    let mut out = Vec::with_capacity(expected_samples);
    out.push(predictor as i16);

    for &byte in &encoded[4..] {
        for shift in [0u8, 4u8] {
            if out.len() >= expected_samples {
                break;
            }
            let nibble = ((byte >> shift) & 0x0F) as usize;
            let step = IMA_STEP_TABLE[step_index as usize];
            let mut vpdiff = step >> 3;
            if (nibble & 4) != 0 {
                vpdiff += step;
            }
            if (nibble & 2) != 0 {
                vpdiff += step >> 1;
            }
            if (nibble & 1) != 0 {
                vpdiff += step >> 2;
            }
            if (nibble & 8) != 0 {
                predictor -= vpdiff;
            } else {
                predictor += vpdiff;
            }
            predictor = predictor.clamp(-32768, 32767);
            step_index = (step_index + IMA_INDEX_TABLE[nibble]).clamp(0, 88);
            out.push(predictor as i16);
        }
        if out.len() >= expected_samples {
            break;
        }
    }
    while out.len() < expected_samples {
        out.push(0);
    }
    out
}

pub fn compute_pcm_rms_u16(pcm: &[i16]) -> u16 {
    if pcm.is_empty() {
        return 0;
    }
    let sum_sq: f64 = pcm.iter().map(|&s| (s as f64) * (s as f64)).sum();
    let rms = (sum_sq / pcm.len() as f64).sqrt();
    rms.clamp(0.0, 32767.0) as u16
}

fn rms_u16_to_level(rms: u16) -> f32 {
    // Normalize speech RMS (~0..8000) into visually responsive 0.0..1.0 bar level.
    ((rms as f32) / 6000.0).clamp(0.0, 1.0)
}

pub fn room_id_hash16(room_id: &str) -> [u8; 16] {
    let digest = Sha256::digest(room_id.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn decode_group_key_bytes(key_b64: &str) -> Option<[u8; 32]> {
    let trimmed = key_b64.trim();
    let raw = B64_URL
        .decode(trimmed)
        .or_else(|_| B64_STD.decode(trimmed))
        .or_else(|_| B64_STD_NO_PAD.decode(trimmed))
        .or_else(|_| B64_URL_PAD.decode(trimmed))
        .ok()?;
    if raw.len() != 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&raw);
    Some(out)
}

#[derive(Debug, Clone)]
pub struct VoiceAudioPacket {
    pub room_hash: [u8; 16],
    pub seq: u32,
    pub timestamp_ms: u32,
    pub rms_level: u16,
    pub pcm: Vec<i16>,
}

impl VoiceAudioPacket {
    pub fn encode_datagram(&self, e2ee_key: Option<&[u8; 32]>) -> Result<Bytes, String> {
        self.encode_datagram_with_codec(e2ee_key, false)
    }

    pub fn encode_datagram_pcm16(&self, e2ee_key: Option<&[u8; 32]>) -> Result<Bytes, String> {
        self.encode_datagram_with_codec(e2ee_key, true)
    }

    fn encode_datagram_with_codec(
        &self,
        e2ee_key: Option<&[u8; 32]>,
        lossless_pcm16: bool,
    ) -> Result<Bytes, String> {
        let compressed = if lossless_pcm16 {
            samples_to_pcm16_le_bytes(&self.pcm)
        } else {
            encode_ima_adpcm(&self.pcm)
        };
        let base_codec = if lossless_pcm16 {
            CODEC_PCM16
        } else {
            CODEC_IMA_ADPCM
        };
        let codec_byte = if e2ee_key.is_some() {
            base_codec | CODEC_E2EE_FLAG | CODEC_RANDOM_NONCE_FLAG
        } else {
            base_codec
        };

        let mut header = [0u8; PACKET_HEADER_LEN];
        header[0..2].copy_from_slice(&PACKET_MAGIC);
        header[2] = PACKET_VERSION;
        header[3] = codec_byte;
        header[4..20].copy_from_slice(&self.room_hash);
        header[20..24].copy_from_slice(&self.seq.to_be_bytes());
        header[24..28].copy_from_slice(&self.timestamp_ms.to_be_bytes());
        header[28..30].copy_from_slice(&(self.pcm.len().min(u16::MAX as usize) as u16).to_be_bytes());
        header[30..32].copy_from_slice(&self.rms_level.to_be_bytes());

        let payload = if let Some(key) = e2ee_key {
            let cipher =
                Aes256Gcm::new_from_slice(key).map_err(|e| format!("invalid group key: {e}"))?;
            let nonce_bytes = random_gcm_nonce();
            let nonce = Nonce::from_slice(&nonce_bytes);
            let ct = cipher
                .encrypt(
                    nonce,
                    Payload {
                        msg: &compressed,
                        aad: &header,
                    },
                )
                .map_err(|e| format!("encrypt audio packet failed: {e}"))?;
            let mut framed = Vec::with_capacity(VOICE_NONCE_LEN + ct.len());
            framed.extend_from_slice(&nonce_bytes);
            framed.extend_from_slice(&ct);
            framed
        } else {
            compressed
        };

        let mut out = Vec::with_capacity(PACKET_HEADER_LEN + payload.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&payload);
        Ok(Bytes::from(out))
    }

    pub fn decode_datagram(raw: &[u8], e2ee_key: Option<&[u8; 32]>) -> Result<Self, String> {
        if raw.len() < PACKET_HEADER_LEN {
            return Err("voice datagram too short".into());
        }
        if raw[0..2] != PACKET_MAGIC || raw[2] != PACKET_VERSION {
            return Err("invalid voice datagram magic or version".into());
        }
        let codec_byte = raw[3];
        let is_encrypted = (codec_byte & CODEC_E2EE_FLAG) != 0;
        let has_random_nonce = (codec_byte & CODEC_RANDOM_NONCE_FLAG) != 0;
        let codec = codec_byte & !(CODEC_E2EE_FLAG | CODEC_RANDOM_NONCE_FLAG);

        let mut room_hash = [0u8; 16];
        room_hash.copy_from_slice(&raw[4..20]);
        let seq = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
        let timestamp_ms = u32::from_be_bytes([raw[24], raw[25], raw[26], raw[27]]);
        let pcm_samples = u16::from_be_bytes([raw[28], raw[29]]) as usize;
        let rms_level = u16::from_be_bytes([raw[30], raw[31]]);

        if pcm_samples == 0 || pcm_samples > 1920 {
            return Err(format!("invalid pcm sample count: {pcm_samples}"));
        }

        let header = &raw[..PACKET_HEADER_LEN];
        let body = &raw[PACKET_HEADER_LEN..];

        let plaintext = if is_encrypted {
            let key = e2ee_key.ok_or_else(|| "missing group e2ee key for voice packet".to_owned())?;
            let cipher =
                Aes256Gcm::new_from_slice(key).map_err(|e| format!("invalid group key: {e}"))?;
            if has_random_nonce {
                if body.len() <= VOICE_NONCE_LEN {
                    return Err("encrypted voice datagram missing random nonce".into());
                }
                let nonce = Nonce::from_slice(&body[..VOICE_NONCE_LEN]);
                cipher
                    .decrypt(
                        nonce,
                        Payload {
                            msg: &body[VOICE_NONCE_LEN..],
                            aad: header,
                        },
                    )
                    .map_err(|_| "decrypt audio packet failed".to_owned())?
            } else {
                // Legacy fallback for peers predating random-nonce framing.
                let mut nonce_bytes = [0u8; 12];
                nonce_bytes[0..8].copy_from_slice(&room_hash[0..8]);
                nonce_bytes[8..12].copy_from_slice(&seq.to_be_bytes());
                let nonce = Nonce::from_slice(&nonce_bytes);
                cipher
                    .decrypt(
                        nonce,
                        Payload {
                            msg: body,
                            aad: header,
                        },
                    )
                    .map_err(|_| "decrypt audio packet failed".to_owned())?
            }
        } else {
            body.to_vec()
        };

        let pcm = match codec {
            CODEC_IMA_ADPCM => decode_ima_adpcm(&plaintext, pcm_samples),
            CODEC_PCM16 => {
                let mut samples = Vec::with_capacity(pcm_samples);
                for chunk in plaintext.chunks_exact(2).take(pcm_samples) {
                    samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
                }
                while samples.len() < pcm_samples {
                    samples.push(0);
                }
                samples
            }
            other => return Err(format!("unsupported voice codec: {other}")),
        };

        Ok(Self {
            room_hash,
            seq,
            timestamp_ms,
            rms_level,
            pcm,
        })
    }
}

/// Mixes multiple PCM16 frames with smooth soft clipping so overlapping speakers never harsh-clip.
pub fn mix_pcm_frames(frames: &[&[i16]], target_len: usize) -> Vec<i16> {
    if frames.is_empty() || target_len == 0 {
        return vec![0i16; target_len];
    }
    if frames.len() == 1 {
        let mut out = Vec::with_capacity(target_len);
        out.extend_from_slice(&frames[0][..frames[0].len().min(target_len)]);
        out.resize(target_len, 0);
        return out;
    }
    let mut out = vec![0i16; target_len];
    for i in 0..target_len {
        let mut acc: f32 = 0.0;
        for f in frames {
            if let Some(&s) = f.get(i) {
                acc += s as f32 / 32768.0;
            }
        }
        // Soft limiter beyond ±0.85 to keep voices clear while preventing digital clipping.
        let limited = if acc.abs() > 0.85 {
            acc.signum() * (0.85 + 0.15 * ((acc.abs() - 0.85) / 0.15).tanh())
        } else {
            acc
        };
        out[i] = (limited * 32767.0).clamp(-32768.0, 32767.0) as i16;
    }
    out
}

pub fn pcm16_le_bytes_to_samples(bytes: &[u8]) -> Vec<i16> {
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        out.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    out
}

pub fn samples_to_pcm16_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Public DTOs (REST + WebSocket + Android)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceParticipantKind {
    Human,
    /// Reserved for future AI Agent voice participation in group calls.
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceParticipantStatus {
    Joined,
    Ringing,
    Declined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTransportKind {
    Local,
    P2pDirect,
    P2pRelay,
    Connecting,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupVoiceParticipantView {
    pub participant_id: String,
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub display_name: String,
    pub kind: VoiceParticipantKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub status: VoiceParticipantStatus,
    pub muted: bool,
    pub speaking: bool,
    pub level: f32,
    pub transport: VoiceTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u32>,
    pub is_self: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupScreenShareState {
    pub sharer_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharer_account_id: Option<String>,
    pub sharer_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharer_client_id: Option<String>,
    pub width: u16,
    pub height: u16,
    pub codec: u8,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupVoiceRoomSnapshot {
    pub group_id: String,
    pub group_name: String,
    pub room_id: String,
    pub initiator_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initiator_account_id: Option<String>,
    pub initiator_name: String,
    pub started_at: DateTime<Utc>,
    pub max_participants: usize,
    pub e2ee_enabled: bool,
    pub joined_count: usize,
    pub self_joined: bool,
    pub self_ringing: bool,
    pub participants: Vec<GroupVoiceParticipantView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_share: Option<GroupScreenShareState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParticipantLevelView {
    pub participant_id: String,
    pub speaking: bool,
    pub level: f32,
    pub transport: VoiceTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u32>,
}

/// Messages pushed from [`GroupVoiceManager`] down to each connected client's WS session.
#[derive(Debug, Clone)]
pub enum LocalClientOutMsg {
    AudioPcm16(Vec<u8>),
    ScreenVideo(Vec<u8>),
    RequestScreenKeyframe,
    ScreenSharePreempted {
        by_name: String,
    },
    RoomState(GroupVoiceRoomSnapshot),
    SpeakingLevels {
        room_id: String,
        levels: Vec<ParticipantLevelView>,
    },
    RoomEnded {
        room_id: String,
        reason: String,
    },
}

// ---------------------------------------------------------------------------
// P2P Control Bi-Stream JSON Frames over `/astmora/group-voice/1`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PeerHandshake {
    group_id: String,
    room_id: String,
    node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
    display_name: String,
    muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PeerHandshakeAck {
    accepted: bool,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PeerControlMsg {
    MuteState {
        muted: bool,
    },
    ScreenShareState {
        sharing: bool,
        #[serde(default)]
        sharer_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sharer_account_id: Option<String>,
        #[serde(default)]
        width: u16,
        #[serde(default)]
        height: u16,
        #[serde(default)]
        codec: u8,
    },
    RequestScreenKeyframe,
    Leave,
    Ping {
        ts_ms: i64,
    },
    Pong {
        ts_ms: i64,
    },
}

async fn write_framed_json<W: AsyncWriteExt + Unpin, T: Serialize>(
    w: &mut W,
    msg: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(msg).map_err(|e| format!("encode control frame failed: {e}"))?;
    if bytes.len() > MAX_CONTROL_FRAME_BYTES {
        return Err("control frame exceeds limit".into());
    }
    let len = (bytes.len() as u32).to_be_bytes();
    w.write_all(&len)
        .await
        .map_err(|e| format!("write frame len failed: {e}"))?;
    w.write_all(&bytes)
        .await
        .map_err(|e| format!("write frame body failed: {e}"))?;
    w.flush()
        .await
        .map_err(|e| format!("flush control frame failed: {e}"))?;
    Ok(())
}

async fn read_framed_json<R: AsyncReadExt + Unpin, T: for<'de> Deserialize<'de>>(
    r: &mut R,
) -> Result<T, String> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)
        .await
        .map_err(|e| format!("read frame len failed: {e}"))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_FRAME_BYTES {
        return Err(format!("invalid control frame size: {len}"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)
        .await
        .map_err(|e| format!("read frame body failed: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("decode control frame failed: {e}"))
}

// ---------------------------------------------------------------------------
// Internal Room State
// ---------------------------------------------------------------------------

struct LocalClientSlot {
    client_id: String,
    display_name: String,
    muted: bool,
    out_tx: mpsc::Sender<LocalClientOutMsg>,
    uplink_queue: VecDeque<Vec<i16>>,
    level: f32,
    last_spoke_at: Option<Instant>,
}

struct RemotePeerLink {
    conn: Connection,
    control_tx: mpsc::Sender<PeerControlMsg>,
    video_tx: mpsc::Sender<Bytes>,
    transport: VoiceTransportKind,
    rtt_ms: Option<u32>,
    downlink_queue: VecDeque<Vec<i16>>,
    downlink_primed: bool,
    level: f32,
    last_spoke_at: Option<Instant>,
}

fn account_participant_key(account_id: &str) -> String {
    format!("acct:{}", account_id.trim())
}

fn normalize_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

#[derive(Debug, Clone)]
struct SelfVoiceIdentity {
    node_id: String,
    device_name: String,
    account_id: Option<String>,
    account_handle: Option<String>,
}

impl SelfVoiceIdentity {
    fn display_name(&self) -> String {
        self.account_handle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.device_name)
            .to_owned()
    }
}

#[derive(Debug, Clone, Default)]
struct ResolvedInviteTargets {
    account_ids: Vec<String>,
    account_names: HashMap<String, String>,
    node_ids: Vec<String>,
    orphan_node_ids: Vec<String>,
    orphan_node_names: HashMap<String, String>,
}

fn best_account_display_name(account_id: &str, members: &[&GroupMemberView]) -> String {
    for m in members {
        if let Some(h) = m
            .account_handle
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return h.to_owned();
        }
    }
    for m in members.iter().filter(|m| m.online) {
        if !m.device_name.trim().is_empty() {
            return m.device_name.trim().to_owned();
        }
    }
    for m in members {
        if !m.device_name.trim().is_empty() {
            return m.device_name.trim().to_owned();
        }
    }
    account_id.chars().take(10).collect()
}

/// Resolves caller invite inputs (account IDs and/or legacy node IDs) into account-centric targets:
/// - Excludes self account (and every device belonging to self account) so a user never calls
///   their own machines.
/// - Expands each target account to all of its group member `node_id`s so Hub mentions and
///   older servers still wake every device of that account simultaneously.
fn resolve_account_invite_targets(
    self_id: &SelfVoiceIdentity,
    members: &[GroupMemberView],
    requested_account_ids: Vec<String>,
    requested_node_ids: Vec<String>,
) -> ResolvedInviteTargets {
    let mut members_by_account: HashMap<String, Vec<&GroupMemberView>> = HashMap::new();
    let mut member_by_node: HashMap<&str, &GroupMemberView> = HashMap::new();
    for m in members {
        member_by_node.insert(m.node_id.as_str(), m);
        let aid = m.account_id.trim();
        if !aid.is_empty() {
            members_by_account
                .entry(aid.to_owned())
                .or_default()
                .push(m);
        }
    }

    let self_acct = self_id.account_id.as_deref();
    let mut out = ResolvedInviteTargets::default();
    let mut seen_accounts: HashSet<String> = HashSet::new();
    let mut seen_nodes: HashSet<String> = HashSet::new();

    let mut add_account =
        |acc_id: String, out: &mut ResolvedInviteTargets, seen_nodes: &mut HashSet<String>| {
            let acc = acc_id.trim().to_owned();
            if acc.is_empty()
                || self_acct == Some(acc.as_str())
                || !seen_accounts.insert(acc.clone())
            {
                return;
            }
            let acct_members = members_by_account
                .get(&acc)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let name = best_account_display_name(&acc, acct_members);
            out.account_names.insert(acc.clone(), name);
            out.account_ids.push(acc);
            for m in acct_members {
                if m.node_id != self_id.node_id && seen_nodes.insert(m.node_id.clone()) {
                    out.node_ids.push(m.node_id.clone());
                }
            }
        };

    for raw_acc in requested_account_ids {
        add_account(raw_acc, &mut out, &mut seen_nodes);
    }

    for raw_node in requested_node_ids {
        let nid = raw_node.trim().to_owned();
        if nid.is_empty() || nid == self_id.node_id {
            continue;
        }
        if let Some(m) = member_by_node.get(nid.as_str()) {
            let aid = m.account_id.trim();
            if !aid.is_empty() {
                if self_acct == Some(aid) {
                    continue;
                }
                add_account(aid.to_owned(), &mut out, &mut seen_nodes);
                continue;
            }
            if seen_nodes.insert(nid.clone()) {
                let label = if !m.device_name.trim().is_empty() {
                    m.device_name.trim().to_owned()
                } else {
                    nid.chars().take(10).collect()
                };
                out.orphan_node_names.insert(nid.clone(), label);
                out.orphan_node_ids.push(nid.clone());
                out.node_ids.push(nid);
            }
        } else if seen_nodes.insert(nid.clone()) {
            out.orphan_node_names
                .insert(nid.clone(), nid.chars().take(10).collect());
            out.orphan_node_ids.push(nid.clone());
            out.node_ids.push(nid);
        }
    }

    out
}

/// Determines whether this node should trigger an incoming call ring for a `start`/`invite` signal.
/// Mirrors WeChat behavior:
/// - Never rings any device belonging to the initiator/inviter's own account.
/// - Rings every online device of every invited account simultaneously.
/// - Falls back to `invited_node_ids` for legacy callers that do not send `invited_account_ids`.
fn should_ring_for_voice_invite(
    self_node_id: &str,
    self_account_id: Option<&str>,
    sender_node_id: &str,
    actor_account_id: Option<&str>,
    invited_account_ids: &[String],
    invited_node_ids: &[String],
) -> bool {
    if sender_node_id == self_node_id {
        return false;
    }
    if let (Some(self_acct), Some(actor_acct)) = (self_account_id, actor_account_id) {
        if self_acct == actor_acct {
            return false;
        }
    }
    if !invited_account_ids.is_empty() {
        if let Some(self_acct) = self_account_id {
            return invited_account_ids.iter().any(|a| a == self_acct);
        }
        return invited_node_ids.iter().any(|id| id == self_node_id);
    }
    invited_node_ids.iter().any(|id| id == self_node_id)
}

struct KnownParticipant {
    node_id: String,
    account_id: Option<String>,
    display_name: String,
    kind: VoiceParticipantKind,
    agent_id: Option<String>,
    status: VoiceParticipantStatus,
    muted: bool,
}

struct AgentAudioChannel {
    agent_id: String,
    display_name: String,
    queue: VecDeque<Vec<i16>>,
    level: f32,
    last_spoke_at: Option<Instant>,
}

struct GroupVoiceRoom {
    group_id: String,
    group_name: String,
    room_id: String,
    room_hash: [u8; 16],
    initiator_node_id: String,
    initiator_account_id: Option<String>,
    initiator_name: String,
    started_at: DateTime<Utc>,
    e2ee_key: Option<[u8; 32]>,
    participants: HashMap<String, KnownParticipant>,
    local_clients: HashMap<String, LocalClientSlot>,
    remote_peers: HashMap<String, RemotePeerLink>,
    /// Reserved audio channels for future AI Agent voice participants.
    agent_channels: HashMap<String, AgentAudioChannel>,
    dialing_peers: HashSet<String>,
    mixer_running: bool,
    tx_seq: u32,
    ring_call_id: Option<String>,
    last_activity_at: Instant,
    screen_share: Option<GroupScreenShareState>,
    last_screen_keyframe: Option<Vec<u8>>,
}

impl GroupVoiceRoom {
    fn has_joined_account(&self, account_id: &str) -> bool {
        self.participants.values().any(|p| {
            p.status == VoiceParticipantStatus::Joined
                && p.account_id.as_deref() == Some(account_id)
        })
    }

    fn clear_non_joined_for_account(&mut self, account_id: &str) {
        let acct_key = account_participant_key(account_id);
        self.participants.retain(|k, p| {
            if p.status == VoiceParticipantStatus::Joined {
                return true;
            }
            k != &acct_key && p.account_id.as_deref() != Some(account_id)
        });
    }

    fn mark_declined_for_account_or_node(&mut self, node_id: &str, account_id: Option<&str>) {
        if let Some(p) = self.participants.get_mut(node_id) {
            if p.status != VoiceParticipantStatus::Joined {
                p.status = VoiceParticipantStatus::Declined;
            }
        }
        if let Some(aid) = account_id {
            let acct_key = account_participant_key(aid);
            for (k, p) in self.participants.iter_mut() {
                if p.status != VoiceParticipantStatus::Joined
                    && (k == &acct_key || p.account_id.as_deref() == Some(aid))
                {
                    p.status = VoiceParticipantStatus::Declined;
                }
            }
        }
    }

    fn snapshot(
        &self,
        self_node_id: &str,
        self_account_id: Option<&str>,
    ) -> GroupVoiceRoomSnapshot {
        let mut views: Vec<GroupVoiceParticipantView> = Vec::new();
        let now = Instant::now();

        // 1. Local clients attached to this astmora-server (supports multiple local devices / tabs).
        if !self.local_clients.is_empty() {
            let multi_local = self.local_clients.len() > 1;
            let mut clients: Vec<&LocalClientSlot> = self.local_clients.values().collect();
            clients.sort_by(|a, b| a.client_id.cmp(&b.client_id));
            for slot in clients {
                let speaking = !slot.muted
                    && slot
                        .last_spoke_at
                        .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(SPEAKING_HOLD_MS));
                views.push(GroupVoiceParticipantView {
                    participant_id: if multi_local {
                        format!("{self_node_id}#{}", slot.client_id)
                    } else {
                        self_node_id.to_owned()
                    },
                    node_id: self_node_id.to_owned(),
                    account_id: self_account_id.map(ToOwned::to_owned),
                    display_name: slot.display_name.clone(),
                    kind: VoiceParticipantKind::Human,
                    agent_id: None,
                    status: VoiceParticipantStatus::Joined,
                    muted: slot.muted,
                    speaking,
                    level: if slot.muted { 0.0 } else { slot.level },
                    transport: VoiceTransportKind::Local,
                    rtt_ms: Some(0),
                    is_self: true,
                });
            }
        }

        // 2. Known participants from Hub / P2P signaling (remote peers + ringing accounts).
        let mut known_list: Vec<(&String, &KnownParticipant)> = self.participants.iter().collect();
        known_list.sort_by(|(ka, _), (kb, _)| ka.cmp(kb));
        for (key, p) in known_list {
            let is_self_node = !p.node_id.is_empty() && p.node_id == self_node_id;
            let is_self_acct = self_account_id.is_some()
                && p.account_id.as_deref() == self_account_id;
            let is_self = is_self_node || is_self_acct;
            if !self.local_clients.is_empty()
                && (is_self_node || (is_self_acct && p.status != VoiceParticipantStatus::Joined))
            {
                continue;
            }
            let link = if p.node_id.is_empty() {
                None
            } else {
                self.remote_peers.get(&p.node_id)
            };
            let (transport, rtt_ms, level, speaking) = if let Some(l) = link {
                let spk = !p.muted
                    && l.last_spoke_at
                        .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(SPEAKING_HOLD_MS));
                (l.transport, l.rtt_ms, if p.muted { 0.0 } else { l.level }, spk)
            } else if p.status == VoiceParticipantStatus::Joined && !is_self_node {
                (VoiceTransportKind::Connecting, None, 0.0, false)
            } else {
                (VoiceTransportKind::Local, None, 0.0, false)
            };
            let participant_id = if !p.node_id.is_empty() {
                p.node_id.clone()
            } else {
                key.clone()
            };
            views.push(GroupVoiceParticipantView {
                participant_id,
                node_id: p.node_id.clone(),
                account_id: p.account_id.clone(),
                display_name: p.display_name.clone(),
                kind: p.kind,
                agent_id: p.agent_id.clone(),
                status: p.status,
                muted: p.muted,
                speaking,
                level,
                transport,
                rtt_ms,
                is_self,
            });
        }

        // 3. Reserved AI Agent participants if attached in the future.
        for ch in self.agent_channels.values() {
            let speaking = ch
                .last_spoke_at
                .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(SPEAKING_HOLD_MS));
            views.push(GroupVoiceParticipantView {
                participant_id: format!("agent:{}", ch.agent_id),
                node_id: self_node_id.to_owned(),
                account_id: None,
                display_name: ch.display_name.clone(),
                kind: VoiceParticipantKind::Agent,
                agent_id: Some(ch.agent_id.clone()),
                status: VoiceParticipantStatus::Joined,
                muted: false,
                speaking,
                level: ch.level,
                transport: VoiceTransportKind::Local,
                rtt_ms: Some(0),
                is_self: false,
            });
        }

        let joined_count = views
            .iter()
            .filter(|v| v.status == VoiceParticipantStatus::Joined)
            .count();
        let self_joined = !self.local_clients.is_empty();
        let self_ringing = !self_joined
            && self.participants.values().any(|p| {
                p.status == VoiceParticipantStatus::Ringing
                    && ((!p.node_id.is_empty() && p.node_id == self_node_id)
                        || (self_account_id.is_some()
                            && p.account_id.as_deref() == self_account_id))
            });

        GroupVoiceRoomSnapshot {
            group_id: self.group_id.clone(),
            group_name: self.group_name.clone(),
            room_id: self.room_id.clone(),
            initiator_node_id: self.initiator_node_id.clone(),
            initiator_account_id: self.initiator_account_id.clone(),
            initiator_name: self.initiator_name.clone(),
            started_at: self.started_at,
            max_participants: MAX_GROUP_VOICE_PARTICIPANTS,
            e2ee_enabled: self.e2ee_key.is_some(),
            joined_count,
            self_joined,
            self_ringing,
            participants: views,
            screen_share: self.screen_share.clone(),
        }
    }

    fn levels_snapshot(&self, self_node_id: &str) -> Vec<ParticipantLevelView> {
        let now = Instant::now();
        let mut out = Vec::new();
        let multi_local = self.local_clients.len() > 1;
        for slot in self.local_clients.values() {
            let speaking = !slot.muted
                && slot
                    .last_spoke_at
                    .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(SPEAKING_HOLD_MS));
            out.push(ParticipantLevelView {
                participant_id: if multi_local {
                    format!("{self_node_id}#{}", slot.client_id)
                } else {
                    self_node_id.to_owned()
                },
                speaking,
                level: if slot.muted { 0.0 } else { slot.level },
                transport: VoiceTransportKind::Local,
                rtt_ms: Some(0),
            });
        }
        for (node_id, link) in &self.remote_peers {
            let muted = self
                .participants
                .get(node_id)
                .map(|p| p.muted)
                .unwrap_or(false);
            let speaking = !muted
                && link
                    .last_spoke_at
                    .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(SPEAKING_HOLD_MS));
            out.push(ParticipantLevelView {
                participant_id: node_id.clone(),
                speaking,
                level: if muted { 0.0 } else { link.level },
                transport: link.transport,
                rtt_ms: link.rtt_ms,
            });
        }
        for ch in self.agent_channels.values() {
            let speaking = ch
                .last_spoke_at
                .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(SPEAKING_HOLD_MS));
            out.push(ParticipantLevelView {
                participant_id: format!("agent:{}", ch.agent_id),
                speaking,
                level: ch.level,
                transport: VoiceTransportKind::Local,
                rtt_ms: Some(0),
            });
        }
        out
    }

    fn joined_remote_node_ids(&self, self_node_id: &str) -> Vec<String> {
        self.participants
            .values()
            .filter(|p| {
                !p.node_id.is_empty()
                    && p.node_id != self_node_id
                    && p.status == VoiceParticipantStatus::Joined
            })
            .map(|p| p.node_id.clone())
            .collect()
    }

    fn has_any_joined(&self) -> bool {
        !self.local_clients.is_empty()
            || self
                .participants
                .values()
                .any(|p| p.status == VoiceParticipantStatus::Joined)
    }

    fn broadcast_state(&self, self_node_id: &str, self_account_id: Option<&str>) {
        let snap = self.snapshot(self_node_id, self_account_id);
        for slot in self.local_clients.values() {
            let _ = slot.out_tx.try_send(LocalClientOutMsg::RoomState(snap.clone()));
        }
    }
}

pub struct LocalVoiceHandle {
    pub client_id: String,
    pub room_id: String,
    pub rx: mpsc::Receiver<LocalClientOutMsg>,
}

// ---------------------------------------------------------------------------
// GroupVoiceManager
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct GroupVoiceManager {
    rooms: Arc<StdMutex<HashMap<String, GroupVoiceRoom>>>,
    groups: GroupManager,
    mesh: MeshManager,
    bus: AttentionBus,
    processed_seqs: Arc<StdMutex<HashMap<String, i64>>>,
}

impl GroupVoiceManager {
    pub fn new(groups: GroupManager, mesh: MeshManager, bus: AttentionBus) -> Self {
        Self {
            rooms: Arc::new(StdMutex::new(HashMap::new())),
            groups,
            mesh,
            bus,
            processed_seqs: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Registers the `/astmora/group-voice/1` QUIC accept handler on [`MeshManager`]
    /// and starts the background listener for `voice.call.signal` group events + stale room GC.
    pub async fn start(&self) {
        let mgr = self.clone();
        let handler: GroupVoiceConnectionHandler = Arc::new(move |peer_auth, conn| {
            let mgr = mgr.clone();
            Box::pin(async move {
                mgr.handle_incoming_p2p_connection(peer_auth, conn).await;
            })
        });
        self.mesh.set_group_voice_handler(Some(handler)).await;

        let mgr_sig = self.clone();
        let mut sig_rx = self.groups.subscribe_voice_signals();
        tokio::spawn(async move {
            loop {
                match sig_rx.recv().await {
                    Ok((group_id, ev)) => {
                        mgr_sig.ingest_signal_event(&group_id, &ev).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        debug!(skipped, "group voice signal listener lagged");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        // Periodic room garbage collection (evicts orphaned rooms with no activity > 5 min).
        let mgr_gc = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(30));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                mgr_gc.prune_stale_rooms().await;
            }
        });
    }

    async fn self_identity(&self) -> SelfVoiceIdentity {
        let (node_id, device_name) = self.groups.local_identity().await;
        let (account_id, account_handle) = self.mesh.local_account_identity().await;
        SelfVoiceIdentity {
            node_id,
            device_name,
            account_id,
            account_handle,
        }
    }

    async fn self_identity_with_members(
        &self,
        group_id: &str,
        members: Option<&[GroupMemberView]>,
    ) -> SelfVoiceIdentity {
        let mut id = self.self_identity().await;
        if id.account_id.is_some() && id.account_handle.is_some() {
            return id;
        }
        let fetched_members;
        let slice = if let Some(m) = members {
            m
        } else if !is_local_group_id(group_id) {
            fetched_members = self.groups.list_members(group_id).await.unwrap_or_default();
            fetched_members.as_slice()
        } else {
            &[]
        };
        if let Some(me) = slice.iter().find(|m| m.node_id == id.node_id) {
            if id.account_id.is_none() {
                id.account_id = normalize_non_empty(Some(&me.account_id));
            }
            if id.account_handle.is_none() {
                id.account_handle = normalize_non_empty(me.account_handle.as_deref());
            }
        }
        id
    }

    fn resolve_e2ee_key(&self, group_id: &str) -> Option<[u8; 32]> {
        self.groups
            .group_key_for(group_id)
            .and_then(|k| decode_group_key_bytes(&k))
    }

    pub async fn get_room(&self, group_id: &str) -> Option<GroupVoiceRoomSnapshot> {
        let self_id = self.self_identity().await;
        let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(group_id)
            .map(|r| r.snapshot(&self_id.node_id, self_id.account_id.as_deref()))
    }

    pub async fn list_active_rooms(&self) -> Vec<GroupVoiceRoomSnapshot> {
        let self_id = self.self_identity().await;
        let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<GroupVoiceRoomSnapshot> = guard
            .values()
            .map(|r| r.snapshot(&self_id.node_id, self_id.account_id.as_deref()))
            .collect();
        list.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        list
    }

    /// Starts a new group voice room (or returns the existing active room) and invites target
    /// accounts (WeChat-style: wakes all online devices under each invited account simultaneously,
    /// while automatically excluding all devices belonging to the caller's own account).
    pub async fn start_call(
        &self,
        group_id: &str,
        invited_account_ids: Vec<String>,
        invited_node_ids: Vec<String>,
    ) -> Result<GroupVoiceRoomSnapshot, String> {
        let members = if is_local_group_id(group_id) {
            Vec::new()
        } else {
            self.groups.list_members(group_id).await.unwrap_or_default()
        };
        let self_id = self
            .self_identity_with_members(group_id, Some(&members))
            .await;
        let self_name = self_id.display_name();
        let group_name = self.groups.resolve_group_name_or_id(group_id).await;
        let e2ee_key = self.resolve_e2ee_key(group_id);

        let resolved = resolve_account_invite_targets(
            &self_id,
            &members,
            invited_account_ids,
            invited_node_ids,
        );

        let (room_id, is_new, snap) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get_mut(group_id) {
                existing.last_activity_at = Instant::now();
                for acc_id in &resolved.account_ids {
                    if existing.has_joined_account(acc_id) {
                        continue;
                    }
                    let key = account_participant_key(acc_id);
                    let display_name = resolved
                        .account_names
                        .get(acc_id)
                        .cloned()
                        .unwrap_or_else(|| acc_id.chars().take(10).collect());
                    existing
                        .participants
                        .entry(key)
                        .and_modify(|p| {
                            if p.status == VoiceParticipantStatus::Declined {
                                p.status = VoiceParticipantStatus::Ringing;
                            }
                            if !display_name.is_empty() {
                                p.display_name = display_name.clone();
                            }
                        })
                        .or_insert_with(|| KnownParticipant {
                            node_id: String::new(),
                            account_id: Some(acc_id.clone()),
                            display_name,
                            kind: VoiceParticipantKind::Human,
                            agent_id: None,
                            status: VoiceParticipantStatus::Ringing,
                            muted: false,
                        });
                }
                for nid in &resolved.orphan_node_ids {
                    existing
                        .participants
                        .entry(nid.clone())
                        .or_insert_with(|| KnownParticipant {
                            node_id: nid.clone(),
                            account_id: None,
                            display_name: resolved
                                .orphan_node_names
                                .get(nid)
                                .cloned()
                                .unwrap_or_else(|| nid.chars().take(10).collect()),
                            kind: VoiceParticipantKind::Human,
                            agent_id: None,
                            status: VoiceParticipantStatus::Ringing,
                            muted: false,
                        });
                }
                existing.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
                (
                    existing.room_id.clone(),
                    false,
                    existing.snapshot(&self_id.node_id, self_id.account_id.as_deref()),
                )
            } else {
                let room_id = format!("gv-{}", Uuid::new_v4().simple());
                let mut participants = HashMap::new();
                participants.insert(
                    self_id.node_id.clone(),
                    KnownParticipant {
                        node_id: self_id.node_id.clone(),
                        account_id: self_id.account_id.clone(),
                        display_name: self_name.clone(),
                        kind: VoiceParticipantKind::Human,
                        agent_id: None,
                        status: VoiceParticipantStatus::Joined,
                        muted: false,
                    },
                );
                for acc_id in &resolved.account_ids {
                    let key = account_participant_key(acc_id);
                    let display_name = resolved
                        .account_names
                        .get(acc_id)
                        .cloned()
                        .unwrap_or_else(|| acc_id.chars().take(10).collect());
                    participants.insert(
                        key,
                        KnownParticipant {
                            node_id: String::new(),
                            account_id: Some(acc_id.clone()),
                            display_name,
                            kind: VoiceParticipantKind::Human,
                            agent_id: None,
                            status: VoiceParticipantStatus::Ringing,
                            muted: false,
                        },
                    );
                }
                for nid in &resolved.orphan_node_ids {
                    participants.insert(
                        nid.clone(),
                        KnownParticipant {
                            node_id: nid.clone(),
                            account_id: None,
                            display_name: resolved
                                .orphan_node_names
                                .get(nid)
                                .cloned()
                                .unwrap_or_else(|| nid.chars().take(10).collect()),
                            kind: VoiceParticipantKind::Human,
                            agent_id: None,
                            status: VoiceParticipantStatus::Ringing,
                            muted: false,
                        },
                    );
                }
                let room = GroupVoiceRoom {
                    group_id: group_id.to_owned(),
                    group_name: group_name.clone(),
                    room_id: room_id.clone(),
                    room_hash: room_id_hash16(&room_id),
                    initiator_node_id: self_id.node_id.clone(),
                    initiator_account_id: self_id.account_id.clone(),
                    initiator_name: self_name.clone(),
                    started_at: Utc::now(),
                    e2ee_key,
                    participants,
                    local_clients: HashMap::new(),
                    remote_peers: HashMap::new(),
                    agent_channels: HashMap::new(),
                    dialing_peers: HashSet::new(),
                    mixer_running: false,
                    tx_seq: 0,
                    ring_call_id: None,
                    last_activity_at: Instant::now(),
                    screen_share: None,
                    last_screen_keyframe: None,
                };
                let snap = room.snapshot(&self_id.node_id, self_id.account_id.as_deref());
                guard.insert(group_id.to_owned(), room);
                (room_id, true, snap)
            }
        };

        let mentions: Vec<GroupMention> = resolved
            .node_ids
            .iter()
            .map(|node_id| GroupMention {
                node_id: node_id.clone(),
                agent_id: None,
            })
            .collect();

        if is_new {
            let _ = self
                .groups
                .post_voice_event(
                    group_id,
                    EVENT_VOICE_CALL_SIGNAL,
                    "",
                    json!({
                        "action": "start",
                        "room_id": room_id,
                        "group_name": group_name,
                        "initiator_node_id": self_id.node_id,
                        "initiator_account_id": self_id.account_id,
                        "initiator_name": self_name,
                        "invited_account_ids": resolved.account_ids,
                        "invited_account_names": resolved.account_names,
                        "invited_node_ids": resolved.node_ids,
                        "max_participants": MAX_GROUP_VOICE_PARTICIPANTS,
                    }),
                    mentions,
                )
                .await;
            let _ = self
                .groups
                .post_voice_event(
                    group_id,
                    EVENT_VOICE_CALL_RECORD,
                    &format!("{self_name} 发起了语音通话"),
                    json!({
                        "record_type": "started",
                        "room_id": room_id,
                        "initiator_name": self_name,
                        "initiator_account_id": self_id.account_id,
                    }),
                    Vec::new(),
                )
                .await;
        } else if !resolved.account_ids.is_empty() || !resolved.node_ids.is_empty() {
            let _ = self
                .groups
                .post_voice_event(
                    group_id,
                    EVENT_VOICE_CALL_SIGNAL,
                    "",
                    json!({
                        "action": "invite",
                        "room_id": room_id,
                        "group_name": group_name,
                        "inviter_node_id": self_id.node_id,
                        "inviter_account_id": self_id.account_id,
                        "inviter_name": self_name,
                        "invited_account_ids": resolved.account_ids,
                        "invited_account_names": resolved.account_names,
                        "invited_node_ids": resolved.node_ids,
                    }),
                    mentions,
                )
                .await;
        }

        self.groups.emit_voice_room_signal(
            group_id,
            Some(group_name),
            Some(format!("{} 人正在语音通话", snap.joined_count.max(1))),
        );
        Ok(snap)
    }

    pub async fn invite_members(
        &self,
        group_id: &str,
        invited_account_ids: Vec<String>,
        invited_node_ids: Vec<String>,
    ) -> Result<GroupVoiceRoomSnapshot, String> {
        let has_room = {
            let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            guard.contains_key(group_id)
        };
        if !has_room {
            return Err("当前群聊没有进行中的语音通话".into());
        }
        self.start_call(group_id, invited_account_ids, invited_node_ids)
            .await
    }

    pub async fn decline_call(&self, group_id: &str) -> Result<(), String> {
        let self_id = self.self_identity_with_members(group_id, None).await;
        let self_name = self_id.display_name();
        let (room_id_opt, ring_call_id) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = guard.get_mut(group_id) {
                room.mark_declined_for_account_or_node(
                    &self_id.node_id,
                    self_id.account_id.as_deref(),
                );
                let call_id = room.ring_call_id.take();
                room.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
                (Some(room.room_id.clone()), call_id)
            } else {
                (None, None)
            }
        };

        if let Some(call_id) = ring_call_id {
            let _ = self.bus.respond_voice_call(
                &call_id,
                VoiceCallStatus::Declined,
                Some(self_name.clone()),
            );
        }

        if let Some(room_id) = room_id_opt {
            let _ = self
                .groups
                .post_voice_event(
                    group_id,
                    EVENT_VOICE_CALL_SIGNAL,
                    "",
                    json!({
                        "action": "decline",
                        "room_id": room_id,
                        "node_id": self_id.node_id,
                        "account_id": self_id.account_id,
                        "display_name": self_name,
                    }),
                    Vec::new(),
                )
                .await;
        }
        self.groups.emit_voice_room_signal(group_id, None, None);
        Ok(())
    }

    /// Attaches a local Web/Desktop/Android client WebSocket into the group voice room.
    /// Automatically creates the room if missing, stops any incoming ringing alert,
    /// broadcasts `join` signal (with `account_id` so other devices of the same account stop
    /// ringing), starts the 20ms N-1 mixer, and dials all joined remote P2P peers.
    pub async fn join_local_client(
        &self,
        group_id: &str,
        client_label: Option<String>,
        initial_muted: bool,
    ) -> Result<(LocalVoiceHandle, GroupVoiceRoomSnapshot), String> {
        let self_id = self.self_identity_with_members(group_id, None).await;
        let self_name = self_id.display_name();
        let display_name = if self_id.account_handle.is_some() {
            self_name.clone()
        } else {
            client_label
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| self_name.clone())
        };

        let has_room = {
            let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            guard.contains_key(group_id)
        };
        if !has_room {
            self.start_call(group_id, Vec::new(), Vec::new()).await?;
        }

        let client_id = format!("c-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let (out_tx, out_rx) = mpsc::channel::<LocalClientOutMsg>(128);

        let (room_id, should_spawn_mixer, should_signal_join, ring_call_id, peers_to_dial, snap) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let room = guard
                .get_mut(group_id)
                .ok_or_else(|| "语音房间不存在".to_owned())?;

            let joined_others = room
                .participants
                .values()
                .filter(|p| {
                    p.node_id != self_id.node_id && p.status == VoiceParticipantStatus::Joined
                })
                .count();
            if room.local_clients.is_empty() && joined_others >= MAX_GROUP_VOICE_PARTICIPANTS {
                return Err(format!(
                    "群语音人数已达上限（最多 {MAX_GROUP_VOICE_PARTICIPANTS} 人）"
                ));
            }

            let was_empty = room.local_clients.is_empty();
            room.local_clients.insert(
                client_id.clone(),
                LocalClientSlot {
                    client_id: client_id.clone(),
                    display_name: display_name.clone(),
                    muted: initial_muted,
                    out_tx: out_tx.clone(),
                    uplink_queue: VecDeque::with_capacity(MAX_JITTER_FRAMES),
                    level: 0.0,
                    last_spoke_at: None,
                },
            );
            // If someone is already sharing their screen, replay the latest keyframe immediately
            // to the newly attached local client so video appears without waiting for the next IDR.
            if let Some(ref kf) = room.last_screen_keyframe {
                let _ = out_tx.try_send(LocalClientOutMsg::ScreenVideo(kf.clone()));
            }
            if let Some(aid) = self_id.account_id.as_deref() {
                room.clear_non_joined_for_account(aid);
            }
            room.participants.insert(
                self_id.node_id.clone(),
                KnownParticipant {
                    node_id: self_id.node_id.clone(),
                    account_id: self_id.account_id.clone(),
                    display_name: self_name.clone(),
                    kind: VoiceParticipantKind::Human,
                    agent_id: None,
                    status: VoiceParticipantStatus::Joined,
                    muted: initial_muted,
                },
            );
            room.last_activity_at = Instant::now();
            let ring_call_id = room.ring_call_id.take();
            let spawn_mixer = !room.mixer_running;
            if spawn_mixer {
                room.mixer_running = true;
            }
            let peers_to_dial = room.joined_remote_node_ids(&self_id.node_id);
            room.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
            (
                room.room_id.clone(),
                spawn_mixer,
                was_empty,
                ring_call_id,
                peers_to_dial,
                room.snapshot(&self_id.node_id, self_id.account_id.as_deref()),
            )
        };

        if let Some(call_id) = ring_call_id {
            let _ = self.bus.respond_voice_call(
                &call_id,
                VoiceCallStatus::Answered,
                Some(display_name.clone()),
            );
        }

        if should_spawn_mixer {
            self.spawn_room_mixer(group_id.to_owned(), room_id.clone());
        }

        if should_signal_join {
            let _ = self
                .groups
                .post_voice_event(
                    group_id,
                    EVENT_VOICE_CALL_SIGNAL,
                    "",
                    json!({
                        "action": "join",
                        "room_id": room_id,
                        "node_id": self_id.node_id,
                        "account_id": self_id.account_id,
                        "display_name": self_name,
                        "muted": initial_muted,
                    }),
                    Vec::new(),
                )
                .await;
        }

        // Dial every remote joined peer over `/astmora/group-voice/1` (Full-Mesh P2P).
        for peer_id in peers_to_dial {
            self.ensure_peer_p2p_connection(group_id, &room_id, &peer_id);
        }

        self.groups.emit_voice_room_signal(
            group_id,
            Some(snap.group_name.clone()),
            Some(format!("{} 人正在语音通话", snap.joined_count)),
        );

        Ok((
            LocalVoiceHandle {
                client_id,
                room_id,
                rx: out_rx,
            },
            snap,
        ))
    }

    /// Feeds raw 16kHz Mono PCM16 frames from a local Web/Desktop/Android client WS into the room.
    pub fn push_local_pcm(&self, group_id: &str, client_id: &str, pcm: Vec<i16>) {
        if pcm.is_empty() {
            return;
        }
        let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
        let Some(room) = guard.get_mut(group_id) else {
            return;
        };
        let is_active_screen_sharer = room
            .screen_share
            .as_ref()
            .and_then(|s| s.sharer_client_id.as_deref())
            == Some(client_id);
        let Some(slot) = room.local_clients.get_mut(client_id) else {
            return;
        };
        room.last_activity_at = Instant::now();
        if slot.muted && !is_active_screen_sharer {
            slot.level = 0.0;
            slot.uplink_queue.clear();
            return;
        }
        // Slice arbitrary incoming buffer into exact 20ms (320 sample) frames.
        for chunk in pcm.chunks(GROUP_VOICE_FRAME_SAMPLES) {
            let mut frame = chunk.to_vec();
            if frame.len() < GROUP_VOICE_FRAME_SAMPLES {
                frame.resize(GROUP_VOICE_FRAME_SAMPLES, 0);
            }
            let rms = compute_pcm_rms_u16(&frame);
            let lvl = rms_u16_to_level(rms);
            slot.level = lvl;
            if lvl >= SPEAKING_RMS_THRESHOLD {
                slot.last_spoke_at = Some(Instant::now());
            }
            while slot.uplink_queue.len() >= MAX_JITTER_FRAMES {
                slot.uplink_queue.pop_front();
            }
            slot.uplink_queue.push_back(frame);
        }
    }

    /// Reserved hook for future AI Agent voice participation: injects 16kHz Mono PCM16 frames
    /// from an AI Agent directly into the group voice room mix + P2P broadcast.
    pub fn inject_agent_pcm_frame(
        &self,
        group_id: &str,
        agent_id: &str,
        display_name: &str,
        pcm: Vec<i16>,
    ) {
        let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
        let Some(room) = guard.get_mut(group_id) else {
            return;
        };
        let ch = room
            .agent_channels
            .entry(agent_id.to_owned())
            .or_insert_with(|| AgentAudioChannel {
                agent_id: agent_id.to_owned(),
                display_name: display_name.to_owned(),
                queue: VecDeque::with_capacity(MAX_JITTER_FRAMES),
                level: 0.0,
                last_spoke_at: None,
            });
        for chunk in pcm.chunks(GROUP_VOICE_FRAME_SAMPLES) {
            let mut frame = chunk.to_vec();
            if frame.len() < GROUP_VOICE_FRAME_SAMPLES {
                frame.resize(GROUP_VOICE_FRAME_SAMPLES, 0);
            }
            let lvl = rms_u16_to_level(compute_pcm_rms_u16(&frame));
            ch.level = lvl;
            if lvl >= SPEAKING_RMS_THRESHOLD {
                ch.last_spoke_at = Some(Instant::now());
            }
            while ch.queue.len() >= MAX_JITTER_FRAMES {
                ch.queue.pop_front();
            }
            ch.queue.push_back(frame);
        }
    }

    pub async fn set_local_muted(&self, group_id: &str, client_id: &str, muted: bool) {
        let self_id = self.self_identity().await;
        let (room_id_opt, aggregate_muted, peer_txs) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get_mut(group_id) else {
                return;
            };
            if let Some(slot) = room.local_clients.get_mut(client_id) {
                slot.muted = muted;
                if muted {
                    slot.level = 0.0;
                    slot.uplink_queue.clear();
                }
            }
            let all_muted = room.local_clients.values().all(|c| c.muted);
            if let Some(p) = room.participants.get_mut(&self_id.node_id) {
                p.muted = all_muted;
            }
            let peer_txs: Vec<mpsc::Sender<PeerControlMsg>> = room
                .remote_peers
                .values()
                .map(|l| l.control_tx.clone())
                .collect();
            room.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
            (Some(room.room_id.clone()), all_muted, peer_txs)
        };

        for tx in peer_txs {
            let _ = tx.try_send(PeerControlMsg::MuteState {
                muted: aggregate_muted,
            });
        }
        if let Some(room_id) = room_id_opt {
            let _ = self
                .groups
                .post_voice_event(
                    group_id,
                    EVENT_VOICE_CALL_SIGNAL,
                    "",
                    json!({
                        "action": "state",
                        "room_id": room_id,
                        "node_id": self_id.node_id,
                        "account_id": self_id.account_id,
                        "muted": aggregate_muted,
                    }),
                    Vec::new(),
                )
                .await;
        }
    }

    pub async fn set_local_screen_share(
        &self,
        group_id: &str,
        client_id: &str,
        sharing: bool,
        width: u16,
        height: u16,
        codec: u8,
    ) {
        let self_id = self.self_identity().await;
        let self_name = self_id.display_name();
        let (peer_txs, preempted_tx, ctrl_msg) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get_mut(group_id) else {
                return;
            };
            room.last_activity_at = Instant::now();
            let mut preempted_tx = None;
            let ctrl_msg = if sharing {
                let sharer_name = room
                    .local_clients
                    .get(client_id)
                    .map(|c| c.display_name.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self_name.clone());
                if let Some(prev) = &room.screen_share {
                    if prev.sharer_node_id == self_id.node_id {
                        if let Some(prev_cid) = prev.sharer_client_id.as_deref() {
                            if prev_cid != client_id {
                                preempted_tx = room
                                    .local_clients
                                    .get(prev_cid)
                                    .map(|c| c.out_tx.clone());
                            }
                        }
                    }
                }
                room.screen_share = Some(GroupScreenShareState {
                    sharer_node_id: self_id.node_id.clone(),
                    sharer_account_id: self_id.account_id.clone(),
                    sharer_name: sharer_name.clone(),
                    sharer_client_id: Some(client_id.to_owned()),
                    width,
                    height,
                    codec,
                    started_at: Utc::now(),
                });
                room.last_screen_keyframe = None;
                Some(PeerControlMsg::ScreenShareState {
                    sharing: true,
                    sharer_name,
                    sharer_account_id: self_id.account_id.clone(),
                    width,
                    height,
                    codec,
                })
            } else {
                let is_owner = room.screen_share.as_ref().is_some_and(|s| {
                    s.sharer_node_id == self_id.node_id
                        && s.sharer_client_id.as_deref() == Some(client_id)
                });
                if is_owner {
                    room.screen_share = None;
                    room.last_screen_keyframe = None;
                    Some(PeerControlMsg::ScreenShareState {
                        sharing: false,
                        sharer_name: self_name.clone(),
                        sharer_account_id: self_id.account_id.clone(),
                        width: 0,
                        height: 0,
                        codec: 0,
                    })
                } else {
                    None
                }
            };
            let peer_txs: Vec<mpsc::Sender<PeerControlMsg>> = room
                .remote_peers
                .values()
                .map(|l| l.control_tx.clone())
                .collect();
            if ctrl_msg.is_some() {
                room.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
            }
            (peer_txs, preempted_tx, ctrl_msg)
        };

        if let Some(tx) = preempted_tx {
            let _ = tx.try_send(LocalClientOutMsg::ScreenSharePreempted {
                by_name: self_name,
            });
        }
        if let Some(msg) = ctrl_msg {
            for tx in peer_txs {
                let _ = tx.try_send(msg.clone());
            }
        }
    }

    /// Receives an `AVSC`-framed screen video packet from a local WS client, caches keyframes,
    /// mirrors to other local clients, and fans out over dedicated P2P QUIC uni-streams.
    pub fn push_local_screen_frame(&self, group_id: &str, client_id: &str, raw_avsc: Vec<u8>) {
        let Some(hdr) = parse_screen_video_header(&raw_avsc) else {
            return;
        };
        let (peer_video_txs, peer_ctrl_txs, local_txs, maybe_ctrl_msg) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get_mut(group_id) else {
                return;
            };
            let Some(sender_name) = room
                .local_clients
                .get(client_id)
                .map(|c| c.display_name.clone())
            else {
                return;
            };
            room.last_activity_at = Instant::now();

            // Check whether this client is the active sharer (or auto-promote if no one is sharing).
            let mut state_changed = false;
            let mut sharer_acct: Option<String> = None;
            let allowed = match room.screen_share.as_mut() {
                Some(st) if st.sharer_client_id.as_deref() == Some(client_id) => {
                    if st.width != hdr.width || st.height != hdr.height || st.codec != hdr.codec {
                        st.width = hdr.width;
                        st.height = hdr.height;
                        st.codec = hdr.codec;
                        state_changed = true;
                    }
                    sharer_acct = st.sharer_account_id.clone();
                    true
                }
                None => {
                    let self_node = room.initiator_node_id.clone();
                    room.screen_share = Some(GroupScreenShareState {
                        sharer_node_id: self_node,
                        sharer_account_id: None,
                        sharer_name: sender_name.clone(),
                        sharer_client_id: Some(client_id.to_owned()),
                        width: hdr.width,
                        height: hdr.height,
                        codec: hdr.codec,
                        started_at: Utc::now(),
                    });
                    state_changed = true;
                    true
                }
                _ => false,
            };
            if !allowed {
                return;
            }
            if hdr.is_keyframe {
                room.last_screen_keyframe = Some(raw_avsc.clone());
            }

            let local_txs: Vec<mpsc::Sender<LocalClientOutMsg>> = room
                .local_clients
                .iter()
                .filter(|(cid, _)| cid.as_str() != client_id)
                .map(|(_, slot)| slot.out_tx.clone())
                .collect();
            let peer_video_txs: Vec<mpsc::Sender<Bytes>> = room
                .remote_peers
                .values()
                .map(|l| l.video_tx.clone())
                .collect();
            let peer_ctrl_txs: Vec<mpsc::Sender<PeerControlMsg>> = if state_changed {
                room.remote_peers
                    .values()
                    .map(|l| l.control_tx.clone())
                    .collect()
            } else {
                Vec::new()
            };
            let maybe_ctrl_msg = if state_changed {
                Some(PeerControlMsg::ScreenShareState {
                    sharing: true,
                    sharer_name: sender_name,
                    sharer_account_id: sharer_acct,
                    width: hdr.width,
                    height: hdr.height,
                    codec: hdr.codec,
                })
            } else {
                None
            };
            (peer_video_txs, peer_ctrl_txs, local_txs, maybe_ctrl_msg)
        };

        if let Some(msg) = maybe_ctrl_msg {
            for tx in peer_ctrl_txs {
                let _ = tx.try_send(msg.clone());
            }
        }
        let shared = Bytes::from(raw_avsc);
        for tx in peer_video_txs {
            let _ = tx.try_send(shared.clone());
        }
        for tx in local_txs {
            let _ = tx.try_send(LocalClientOutMsg::ScreenVideo(shared.to_vec()));
        }
    }

    pub async fn request_screen_keyframe(&self, group_id: &str) {
        let self_id = self.self_identity().await;
        let (local_sharer_tx, remote_sharer_tx, cached_kf_targets) = {
            let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get(group_id) else {
                return;
            };
            let Some(st) = &room.screen_share else {
                return;
            };
            let local_sharer_tx = if st.sharer_node_id == self_id.node_id {
                st.sharer_client_id
                    .as_deref()
                    .and_then(|cid| room.local_clients.get(cid))
                    .map(|c| c.out_tx.clone())
            } else {
                None
            };
            let remote_sharer_tx = if st.sharer_node_id != self_id.node_id {
                room.remote_peers
                    .get(&st.sharer_node_id)
                    .map(|l| l.control_tx.clone())
            } else {
                None
            };
            let cached_kf_targets = room.last_screen_keyframe.clone().map(|kf| {
                let txs: Vec<mpsc::Sender<LocalClientOutMsg>> = room
                    .local_clients
                    .iter()
                    .filter(|(cid, _)| st.sharer_client_id.as_deref() != Some(cid.as_str()))
                    .map(|(_, c)| c.out_tx.clone())
                    .collect();
                (kf, txs)
            });
            (local_sharer_tx, remote_sharer_tx, cached_kf_targets)
        };
        if let Some((kf, txs)) = cached_kf_targets {
            for tx in txs {
                let _ = tx.try_send(LocalClientOutMsg::ScreenVideo(kf.clone()));
            }
        }
        if let Some(tx) = local_sharer_tx {
            let _ = tx.try_send(LocalClientOutMsg::RequestScreenKeyframe);
        }
        if let Some(tx) = remote_sharer_tx {
            let _ = tx.try_send(PeerControlMsg::RequestScreenKeyframe);
        }
    }

    pub async fn leave_local_client(&self, group_id: &str, client_id: &str) {
        let self_id = self.self_identity().await;
        let self_name = self_id.display_name();
        let (
            room_id_opt,
            last_local_left,
            room_ended,
            duration_secs,
            peer_conns,
            peer_txs,
            stop_share_peer_txs,
            group_name,
        ) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get_mut(group_id) else {
                return;
            };
            room.local_clients.remove(client_id);
            let mut stop_share_peer_txs = Vec::new();
            let was_sharer = room.screen_share.as_ref().is_some_and(|s| {
                s.sharer_node_id == self_id.node_id
                    && (s.sharer_client_id.as_deref() == Some(client_id)
                        || room.local_clients.is_empty())
            });
            if was_sharer {
                room.screen_share = None;
                room.last_screen_keyframe = None;
                stop_share_peer_txs = room
                    .remote_peers
                    .values()
                    .map(|l| l.control_tx.clone())
                    .collect();
            }
            let last_local = room.local_clients.is_empty();
            let mut peer_conns = Vec::new();
            let mut peer_txs = Vec::new();
            let room_id = room.room_id.clone();
            let group_name = room.group_name.clone();
            let duration_secs = (Utc::now() - room.started_at).num_seconds().max(0) as u64;

            if last_local {
                room.participants.remove(&self_id.node_id);
                for (_, link) in room.remote_peers.drain() {
                    peer_txs.push(link.control_tx);
                    peer_conns.push(link.conn);
                }
                room.dialing_peers.clear();
            }

            let ended = last_local && !room.has_any_joined();
            if ended {
                if let Some(call_id) = room.ring_call_id.take() {
                    let _ = self.bus.respond_voice_call(
                        &call_id,
                        VoiceCallStatus::Cancelled,
                        Some("room_ended".into()),
                    );
                }
                guard.remove(group_id);
            } else {
                room.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
            }
            (
                Some(room_id),
                last_local,
                ended,
                duration_secs,
                peer_conns,
                peer_txs,
                stop_share_peer_txs,
                group_name,
            )
        };

        if !last_local_left {
            for tx in stop_share_peer_txs {
                let _ = tx.try_send(PeerControlMsg::ScreenShareState {
                    sharing: false,
                    sharer_name: self_name.clone(),
                    sharer_account_id: self_id.account_id.clone(),
                    width: 0,
                    height: 0,
                    codec: 0,
                });
            }
        }
        for tx in peer_txs {
            let _ = tx.send(PeerControlMsg::Leave).await;
        }
        for conn in peer_conns {
            conn.close(0u32.into(), b"left group voice");
        }

        if let Some(room_id) = room_id_opt {
            if last_local_left {
                let _ = self
                    .groups
                    .post_voice_event(
                        group_id,
                        EVENT_VOICE_CALL_SIGNAL,
                        "",
                        json!({
                            "action": "leave",
                            "room_id": room_id,
                            "node_id": self_id.node_id,
                            "account_id": self_id.account_id,
                            "display_name": self_name,
                        }),
                        Vec::new(),
                    )
                    .await;
            }
            if room_ended {
                let _ = self
                    .groups
                    .post_voice_event(
                        group_id,
                        EVENT_VOICE_CALL_SIGNAL,
                        "",
                        json!({
                            "action": "end",
                            "room_id": room_id,
                            "duration_secs": duration_secs,
                        }),
                        Vec::new(),
                    )
                    .await;
                let mins = duration_secs / 60;
                let secs = duration_secs % 60;
                let _ = self
                    .groups
                    .post_voice_event(
                        group_id,
                        EVENT_VOICE_CALL_RECORD,
                        &format!("语音通话已结束 · 时长 {mins:02}:{secs:02}"),
                        json!({
                            "record_type": "ended",
                            "room_id": room_id,
                            "duration_secs": duration_secs,
                        }),
                        Vec::new(),
                    )
                    .await;
            }
        }

        self.groups.emit_voice_room_signal(
            group_id,
            Some(group_name),
            if room_ended {
                Some("语音通话已结束".into())
            } else {
                None
            },
        );
    }

    /// Force-leaves all local clients in a group voice room (REST `/leave` convenience endpoint).
    pub async fn leave_all_local(&self, group_id: &str) {
        let client_ids: Vec<String> = {
            let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .get(group_id)
                .map(|r| r.local_clients.keys().cloned().collect())
                .unwrap_or_default()
        };
        if client_ids.is_empty() {
            // Even if no local WS is open, remove self if listed as ringing/joined.
            self.leave_local_client(group_id, "").await;
            return;
        }
        for cid in client_ids {
            self.leave_local_client(group_id, &cid).await;
        }
    }

    // -----------------------------------------------------------------------
    // 20ms Room N-1 Audio Mixer & P2P Datagram Fan-Out
    // -----------------------------------------------------------------------

    fn spawn_room_mixer(&self, group_id: String, room_id: String) {
        let mgr = self.clone();
        tokio::spawn(async move {
            let self_node_id = mgr.self_identity().await.node_id;
            let mut ticker = tokio::time::interval(Duration::from_millis(GROUP_VOICE_FRAME_MS as u64));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut tick_count: u64 = 0;

            loop {
                ticker.tick().await;
                tick_count = tick_count.wrapping_add(1);

                let mut outbound_datagram: Option<(Bytes, Vec<Connection>)> = None;
                let mut local_deliveries: Vec<(mpsc::Sender<LocalClientOutMsg>, Vec<u8>)> = Vec::new();
                let mut level_broadcast: Option<(Vec<mpsc::Sender<LocalClientOutMsg>>, Vec<ParticipantLevelView>)> = None;
                let mut keep_running = true;

                {
                    let mut guard = mgr.rooms.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(room) = guard.get_mut(&group_id) else {
                        break;
                    };
                    if room.room_id != room_id || room.local_clients.is_empty() {
                        room.mixer_running = false;
                        keep_running = false;
                    } else {
                        // 1. Pop one 20ms frame from each local client.
                        let mut local_frames: Vec<(String, Vec<i16>)> = Vec::new();
                        for (cid, slot) in room.local_clients.iter_mut() {
                            if let Some(frame) = slot.uplink_queue.pop_front() {
                                local_frames.push((cid.clone(), frame));
                            } else {
                                slot.level *= 0.85;
                            }
                        }

                        // 2. Pop one 20ms frame from each remote P2P peer (with 40ms jitter priming to prevent Wi-Fi crackles).
                        let mut remote_frames: Vec<(String, Vec<i16>)> = Vec::new();
                        for (nid, link) in room.remote_peers.iter_mut() {
                            if !link.downlink_primed && link.downlink_queue.len() >= 2 {
                                link.downlink_primed = true;
                            }
                            if link.downlink_primed {
                                if let Some(frame) = link.downlink_queue.pop_front() {
                                    remote_frames.push((nid.clone(), frame));
                                } else {
                                    link.downlink_primed = false;
                                    link.level *= 0.85;
                                }
                            } else {
                                link.level *= 0.85;
                            }
                            if tick_count % 25 == 0 {
                                let (path_kind, rtt_ms) = observe_connection_path(&link.conn);
                                link.transport = match path_kind {
                                    PathKind::Direct(_) => VoiceTransportKind::P2pDirect,
                                    PathKind::Relay(_) => VoiceTransportKind::P2pRelay,
                                    PathKind::Unknown => VoiceTransportKind::Connecting,
                                };
                                link.rtt_ms = rtt_ms;
                            }
                        }

                        // 3. Pop reserved AI Agent frames (if any).
                        let mut agent_frames: Vec<Vec<i16>> = Vec::new();
                        for ch in room.agent_channels.values_mut() {
                            if let Some(frame) = ch.queue.pop_front() {
                                agent_frames.push(frame);
                            } else {
                                ch.level *= 0.85;
                            }
                        }

                        // 4. Fan out mixed local microphone audio to all remote P2P peers via QUIC Datagram.
                        if !room.remote_peers.is_empty() && (!local_frames.is_empty() || !agent_frames.is_empty()) {
                            let mut refs: Vec<&[i16]> = local_frames
                                .iter()
                                .map(|(_, f)| f.as_slice())
                                .collect();
                            for af in &agent_frames {
                                refs.push(af.as_slice());
                            }
                            let mixed_up = mix_pcm_frames(&refs, GROUP_VOICE_FRAME_SAMPLES);
                            let rms = compute_pcm_rms_u16(&mixed_up);
                            // Keep continuous lossless PCM16 while screen sharing (no DTX chopping on quiet media);
                            // otherwise gentle DTX saves bandwidth during pure silence.
                            if room.screen_share.is_some() || rms >= 20 || tick_count % 15 == 0 {
                                room.tx_seq = room.tx_seq.wrapping_add(1);
                                let pkt = VoiceAudioPacket {
                                    room_hash: room.room_hash,
                                    seq: room.tx_seq,
                                    timestamp_ms: (tick_count * GROUP_VOICE_FRAME_MS as u64) as u32,
                                    rms_level: rms,
                                    pcm: mixed_up,
                                };
                                let conns: Vec<Connection> = room
                                    .remote_peers
                                    .values()
                                    .map(|l| l.conn.clone())
                                    .collect();
                                let use_pcm16 = conns
                                    .iter()
                                    .all(|c| c.max_datagram_size().unwrap_or(1200) >= 720);
                                let encoded = if use_pcm16 {
                                    pkt.encode_datagram_pcm16(room.e2ee_key.as_ref())
                                } else {
                                    pkt.encode_datagram(room.e2ee_key.as_ref())
                                };
                                if let Ok(dgram) = encoded {
                                    outbound_datagram = Some((dgram, conns));
                                }
                            }
                        }

                        // 5. N-1 Mix for every local client (exclude the client's own mic to avoid echo).
                        for (cid, slot) in &room.local_clients {
                            let mut inputs: Vec<&[i16]> = Vec::new();
                            for (_, f) in &remote_frames {
                                inputs.push(f.as_slice());
                            }
                            for (other_cid, f) in &local_frames {
                                if other_cid != cid {
                                    inputs.push(f.as_slice());
                                }
                            }
                            for af in &agent_frames {
                                inputs.push(af.as_slice());
                            }
                            if !inputs.is_empty() {
                                let mixed_down = mix_pcm_frames(&inputs, GROUP_VOICE_FRAME_SAMPLES);
                                local_deliveries.push((
                                    slot.out_tx.clone(),
                                    samples_to_pcm16_le_bytes(&mixed_down),
                                ));
                            }
                        }

                        // 6. Push speaking level telemetry every 120ms (6 ticks).
                        if tick_count % 6 == 0 {
                            let txs: Vec<mpsc::Sender<LocalClientOutMsg>> = room
                                .local_clients
                                .values()
                                .map(|c| c.out_tx.clone())
                                .collect();
                            let levels = room.levels_snapshot(&self_node_id);
                            level_broadcast = Some((txs, levels));
                        }
                    }
                }

                if !keep_running {
                    break;
                }

                if let Some((dgram, conns)) = outbound_datagram {
                    for conn in conns {
                        let _ = conn.send_datagram(dgram.clone());
                    }
                }
                for (tx, pcm_bytes) in local_deliveries {
                    let _ = tx.try_send(LocalClientOutMsg::AudioPcm16(pcm_bytes));
                }
                if let Some((txs, levels)) = level_broadcast {
                    for tx in txs {
                        let _ = tx.try_send(LocalClientOutMsg::SpeakingLevels {
                            room_id: room_id.clone(),
                            levels: levels.clone(),
                        });
                    }
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // P2P Full-Mesh Dial & Accept over `/astmora/group-voice/1`
    // -----------------------------------------------------------------------

    fn ensure_peer_p2p_connection(&self, group_id: &str, room_id: &str, peer_node_id: &str) {
        if is_local_group_id(group_id) || peer_node_id.trim().is_empty() {
            return;
        }
        {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get_mut(group_id) else {
                return;
            };
            if room.room_id != room_id || room.local_clients.is_empty() {
                return;
            }
            if room.remote_peers.contains_key(peer_node_id)
                || !room.dialing_peers.insert(peer_node_id.to_owned())
            {
                return;
            }
        }

        let mgr = self.clone();
        let group_id = group_id.to_owned();
        let room_id = room_id.to_owned();
        let peer_node_id = peer_node_id.to_owned();
        tokio::spawn(async move {
            let res = mgr
                .dial_and_attach_peer(&group_id, &room_id, &peer_node_id)
                .await;
            {
                let mut guard = mgr.rooms.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(room) = guard.get_mut(&group_id) {
                    room.dialing_peers.remove(&peer_node_id);
                }
            }
            if let Err(err) = res {
                warn!(
                    group_id = %group_id,
                    peer = %peer_node_id,
                    %err,
                    "group voice P2P dial failed"
                );
            }
        });
    }

    async fn dial_and_attach_peer(
        &self,
        group_id: &str,
        room_id: &str,
        peer_node_id: &str,
    ) -> Result<(), String> {
        let self_id = self.self_identity_with_members(group_id, None).await;
        let self_name = self_id.display_name();
        if peer_node_id == self_id.node_id {
            return Ok(());
        }
        let local_muted = {
            let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .get(group_id)
                .map(|r| !r.local_clients.is_empty() && r.local_clients.values().all(|c| c.muted))
                .unwrap_or(false)
        };

        let conn = self.mesh.connect_group_voice(peer_node_id).await?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("open group voice control stream failed: {e}"))?;

        write_framed_json(
            &mut send,
            &PeerHandshake {
                group_id: group_id.to_owned(),
                room_id: room_id.to_owned(),
                node_id: self_id.node_id.clone(),
                account_id: self_id.account_id.clone(),
                display_name: self_name,
                muted: local_muted,
            },
        )
        .await?;

        let ack: PeerHandshakeAck = tokio::time::timeout(
            Duration::from_secs(6),
            read_framed_json(&mut recv),
        )
        .await
        .map_err(|_| "group voice handshake timed out".to_owned())??;

        if !ack.accepted {
            conn.close(403u32.into(), ack.reason.as_bytes());
            return Err(format!("peer rejected group voice: {}", ack.reason));
        }

        let peer_display = if ack.display_name.trim().is_empty() {
            peer_node_id.chars().take(10).collect()
        } else {
            ack.display_name
        };

        self.attach_peer_connection(
            group_id,
            room_id,
            peer_node_id,
            normalize_non_empty(ack.account_id.as_deref()),
            peer_display,
            ack.muted,
            conn,
            send,
            recv,
            true,
        )
        .await;
        Ok(())
    }

    async fn handle_incoming_p2p_connection(&self, peer_auth: PeerAuthInfo, conn: Connection) {
        let remote_node_id = peer_auth.remote_node_id.clone();
        let bi = match tokio::time::timeout(Duration::from_secs(6), conn.accept_bi()).await {
            Ok(Ok(pair)) => pair,
            _ => {
                conn.close(403u32.into(), b"handshake timeout");
                return;
            }
        };
        let (mut send, mut recv) = bi;
        let hs: PeerHandshake = match tokio::time::timeout(
            Duration::from_secs(5),
            read_framed_json(&mut recv),
        )
        .await
        {
            Ok(Ok(h)) => h,
            _ => {
                conn.close(400u32.into(), b"invalid handshake");
                return;
            }
        };

        // Fail-closed identity check: handshake node_id must match verified Ed25519 QUIC peer.
        if hs.node_id.trim() != remote_node_id {
            let _ = write_framed_json(
                &mut send,
                &PeerHandshakeAck {
                    accepted: false,
                    reason: "node identity mismatch".into(),
                    node_id: String::new(),
                    account_id: None,
                    display_name: String::new(),
                    muted: false,
                },
            )
            .await;
            conn.close(403u32.into(), b"identity mismatch");
            return;
        }

        // Fail-closed group membership check.
        let members = self.groups.list_members(&hs.group_id).await.ok();
        let remote_member = members
            .as_deref()
            .and_then(|list| list.iter().find(|m| m.node_id == remote_node_id));
        let Some(remote_member) = remote_member else {
            let _ = write_framed_json(
                &mut send,
                &PeerHandshakeAck {
                    accepted: false,
                    reason: "not a group member".into(),
                    node_id: String::new(),
                    account_id: None,
                    display_name: String::new(),
                    muted: false,
                },
            )
            .await;
            conn.close(403u32.into(), b"not a group member");
            return;
        };

        // Check active local participation in the target room.
        let self_id = self
            .self_identity_with_members(&hs.group_id, members.as_deref())
            .await;
        let self_name = self_id.display_name();
        let (room_ok, local_muted) = {
            let guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            match guard.get(&hs.group_id) {
                Some(r) if r.room_id == hs.room_id && !r.local_clients.is_empty() => {
                    (true, r.local_clients.values().all(|c| c.muted))
                }
                _ => (false, false),
            }
        };

        if !room_ok {
            let _ = write_framed_json(
                &mut send,
                &PeerHandshakeAck {
                    accepted: false,
                    reason: "room not active on this node".into(),
                    node_id: self_id.node_id,
                    account_id: self_id.account_id,
                    display_name: self_name,
                    muted: false,
                },
            )
            .await;
            conn.close(404u32.into(), b"room inactive");
            return;
        }

        if write_framed_json(
            &mut send,
            &PeerHandshakeAck {
                accepted: true,
                reason: String::new(),
                node_id: self_id.node_id,
                account_id: self_id.account_id,
                display_name: self_name,
                muted: local_muted,
            },
        )
        .await
        .is_err()
        {
            conn.close(500u32.into(), b"ack write failed");
            return;
        }

        let peer_account_id = normalize_non_empty(hs.account_id.as_deref())
            .or_else(|| normalize_non_empty(Some(&remote_member.account_id)));
        let peer_display = if !hs.display_name.trim().is_empty() {
            hs.display_name
        } else if let Some(h) = normalize_non_empty(remote_member.account_handle.as_deref()) {
            h
        } else if !remote_member.device_name.trim().is_empty() {
            remote_member.device_name.clone()
        } else {
            remote_node_id.chars().take(10).collect()
        };

        self.attach_peer_connection(
            &hs.group_id,
            &hs.room_id,
            &remote_node_id,
            peer_account_id,
            peer_display,
            hs.muted,
            conn,
            send,
            recv,
            false,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn attach_peer_connection(
        &self,
        group_id: &str,
        room_id: &str,
        peer_node_id: &str,
        peer_account_id: Option<String>,
        display_name: String,
        peer_muted: bool,
        conn: Connection,
        mut send: astmora_mesh::SendStream,
        mut recv: astmora_mesh::RecvStream,
        is_outbound: bool,
    ) {
        let self_id = self.self_identity().await;
        let self_node_id = self_id.node_id;
        let self_account_id = self_id.account_id;
        let (path_kind, rtt_ms) = observe_connection_path(&conn);
        let transport = match path_kind {
            PathKind::Direct(_) => VoiceTransportKind::P2pDirect,
            PathKind::Relay(_) => VoiceTransportKind::P2pRelay,
            PathKind::Unknown => VoiceTransportKind::Connecting,
        };
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<PeerControlMsg>(32);
        let (video_tx, mut video_rx) = mpsc::channel::<Bytes>(32);

        let (accepted, e2ee_key, room_hash, initial_share_announce, initial_kf, local_sharer_kf_tx) = {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let Some(room) = guard.get_mut(group_id) else {
                conn.close(0u32.into(), b"room closed");
                return;
            };
            if room.room_id != room_id || room.local_clients.is_empty() {
                conn.close(0u32.into(), b"room inactive");
                return;
            }
            // Glare resolution: if both sides dialed simultaneously, keep the connection
            // initiated by the lexicographically larger node_id.
            if let Some(existing) = room.remote_peers.get(peer_node_id) {
                if existing.conn.close_reason().is_none() {
                    let prefer_new = if is_outbound {
                        self_node_id > peer_node_id.to_owned()
                    } else {
                        peer_node_id.to_owned() > self_node_id
                    };
                    if !prefer_new {
                        conn.close(0u32.into(), b"glare duplicate");
                        return;
                    }
                    existing.conn.close(0u32.into(), b"replaced by preferred glare conn");
                }
            }
            if let Some(aid) = peer_account_id.as_deref() {
                room.clear_non_joined_for_account(aid);
            }
            room.participants.insert(
                peer_node_id.to_owned(),
                KnownParticipant {
                    node_id: peer_node_id.to_owned(),
                    account_id: peer_account_id.clone(),
                    display_name: display_name.clone(),
                    kind: VoiceParticipantKind::Human,
                    agent_id: None,
                    status: VoiceParticipantStatus::Joined,
                    muted: peer_muted,
                },
            );
            room.remote_peers.insert(
                peer_node_id.to_owned(),
                RemotePeerLink {
                    conn: conn.clone(),
                    control_tx: ctrl_tx.clone(),
                    video_tx: video_tx.clone(),
                    transport,
                    rtt_ms,
                    downlink_queue: VecDeque::with_capacity(MAX_JITTER_FRAMES),
                    downlink_primed: false,
                    level: 0.0,
                    last_spoke_at: None,
                },
            );
            let initial_share_announce = room
                .screen_share
                .as_ref()
                .filter(|s| s.sharer_node_id == self_node_id)
                .map(|s| PeerControlMsg::ScreenShareState {
                    sharing: true,
                    sharer_name: s.sharer_name.clone(),
                    sharer_account_id: s.sharer_account_id.clone(),
                    width: s.width,
                    height: s.height,
                    codec: s.codec,
                });
            let initial_kf = if initial_share_announce.is_some() {
                room.last_screen_keyframe.clone().map(Bytes::from)
            } else {
                None
            };
            let local_sharer_kf_tx = room
                .screen_share
                .as_ref()
                .filter(|s| s.sharer_node_id == self_node_id)
                .and_then(|s| s.sharer_client_id.as_deref())
                .and_then(|cid| room.local_clients.get(cid))
                .map(|c| c.out_tx.clone());
            room.broadcast_state(&self_node_id, self_account_id.as_deref());
            (
                true,
                room.e2ee_key,
                room.room_hash,
                initial_share_announce,
                initial_kf,
                local_sharer_kf_tx,
            )
        };
        if !accepted {
            return;
        }
        if let Some(msg) = initial_share_announce {
            let _ = ctrl_tx.try_send(msg);
        }
        if let Some(kf) = initial_kf {
            let _ = video_tx.try_send(kf);
        }
        if let Some(tx) = local_sharer_kf_tx {
            let _ = tx.try_send(LocalClientOutMsg::RequestScreenKeyframe);
        }

        info!(
            group_id = %group_id,
            peer = %peer_node_id,
            transport = ?transport,
            "attached P2P group voice peer"
        );

        // Task 1: control writer
        let writer_task = tokio::spawn(async move {
            while let Some(msg) = ctrl_rx.recv().await {
                if write_framed_json(&mut send, &msg).await.is_err() {
                    break;
                }
            }
        });

        // Task 2: control reader
        let mgr_ctrl = self.clone();
        let gid_ctrl = group_id.to_owned();
        let rid_ctrl = room_id.to_owned();
        let pid_ctrl = peer_node_id.to_owned();
        let peer_acct_ctrl = peer_account_id.clone();
        let peer_name_ctrl = display_name.clone();
        let self_id_ctrl = self_node_id.clone();
        let self_acct_ctrl = self_account_id.clone();
        let ctrl_reader = tokio::spawn(async move {
            while let Ok(msg) = read_framed_json::<_, PeerControlMsg>(&mut recv).await {
                match msg {
                    PeerControlMsg::MuteState { muted } => {
                        let mut guard = mgr_ctrl.rooms.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(room) = guard.get_mut(&gid_ctrl) {
                            if room.room_id == rid_ctrl {
                                if let Some(p) = room.participants.get_mut(&pid_ctrl) {
                                    p.muted = muted;
                                }
                                if muted {
                                    if let Some(link) = room.remote_peers.get_mut(&pid_ctrl) {
                                        link.level = 0.0;
                                        link.downlink_queue.clear();
                                    }
                                }
                                room.broadcast_state(&self_id_ctrl, self_acct_ctrl.as_deref());
                            }
                        }
                    }
                    PeerControlMsg::ScreenShareState {
                        sharing,
                        sharer_name,
                        sharer_account_id,
                        width,
                        height,
                        codec,
                    } => {
                        let preempted_tx = {
                            let mut guard =
                                mgr_ctrl.rooms.lock().unwrap_or_else(|e| e.into_inner());
                            let mut preempted = None;
                            if let Some(room) = guard.get_mut(&gid_ctrl) {
                                if room.room_id == rid_ctrl {
                                    room.last_activity_at = Instant::now();
                                    if sharing {
                                        let label = if !sharer_name.trim().is_empty() {
                                            sharer_name.clone()
                                        } else {
                                            peer_name_ctrl.clone()
                                        };
                                        if let Some(prev) = &room.screen_share {
                                            if prev.sharer_node_id == self_id_ctrl {
                                                if let Some(prev_cid) =
                                                    prev.sharer_client_id.as_deref()
                                                {
                                                    preempted = room
                                                        .local_clients
                                                        .get(prev_cid)
                                                        .map(|c| (c.out_tx.clone(), label.clone()));
                                                }
                                            }
                                        }
                                        room.screen_share = Some(GroupScreenShareState {
                                            sharer_node_id: pid_ctrl.clone(),
                                            sharer_account_id: sharer_account_id
                                                .or_else(|| peer_acct_ctrl.clone()),
                                            sharer_name: label,
                                            sharer_client_id: None,
                                            width,
                                            height,
                                            codec,
                                            started_at: Utc::now(),
                                        });
                                        room.last_screen_keyframe = None;
                                    } else if room
                                        .screen_share
                                        .as_ref()
                                        .is_some_and(|s| s.sharer_node_id == pid_ctrl)
                                    {
                                        room.screen_share = None;
                                        room.last_screen_keyframe = None;
                                    }
                                    room.broadcast_state(&self_id_ctrl, self_acct_ctrl.as_deref());
                                }
                            }
                            preempted
                        };
                        if let Some((tx, by_name)) = preempted_tx {
                            let _ = tx.try_send(LocalClientOutMsg::ScreenSharePreempted { by_name });
                        }
                    }
                    PeerControlMsg::RequestScreenKeyframe => {
                        let local_sharer_tx = {
                            let guard = mgr_ctrl.rooms.lock().unwrap_or_else(|e| e.into_inner());
                            guard
                                .get(&gid_ctrl)
                                .filter(|r| r.room_id == rid_ctrl)
                                .and_then(|r| {
                                    let st = r.screen_share.as_ref()?;
                                    if st.sharer_node_id != self_id_ctrl {
                                        return None;
                                    }
                                    let cid = st.sharer_client_id.as_deref()?;
                                    r.local_clients.get(cid).map(|c| c.out_tx.clone())
                                })
                        };
                        if let Some(tx) = local_sharer_tx {
                            let _ = tx.try_send(LocalClientOutMsg::RequestScreenKeyframe);
                        }
                    }
                    PeerControlMsg::Leave => break,
                    PeerControlMsg::Ping { ts_ms } => {
                        let tx = {
                            let guard = mgr_ctrl.rooms.lock().unwrap_or_else(|e| e.into_inner());
                            guard
                                .get(&gid_ctrl)
                                .and_then(|r| r.remote_peers.get(&pid_ctrl))
                                .map(|l| l.control_tx.clone())
                        };
                        if let Some(tx) = tx {
                            let _ = tx.try_send(PeerControlMsg::Pong { ts_ms });
                        }
                    }
                    PeerControlMsg::Pong { .. } => {}
                }
            }
        });

        // Task 3a: QUIC Uni-Stream screen video writer (isolated from 20ms audio datagrams)
        let conn_vtx = conn.clone();
        let video_writer_task = tokio::spawn(async move {
            let mut uni_opt: Option<astmora_mesh::SendStream> = None;
            let mut wire_seq: u32 = 0;
            while let Some(raw_avsc) = video_rx.recv().await {
                wire_seq = wire_seq.wrapping_add(1);
                let Ok(wire_body) =
                    encrypt_screen_wire_frame(&raw_avsc, &room_hash, e2ee_key.as_ref(), wire_seq)
                else {
                    continue;
                };
                if wire_body.len() > MAX_SCREEN_FRAME_BYTES + 64 {
                    continue;
                }
                if uni_opt.is_none() {
                    match conn_vtx.open_uni().await {
                        Ok(mut s) => {
                            let mut hdr = [0u8; 17];
                            hdr[0..16].copy_from_slice(&room_hash);
                            hdr[16] = if e2ee_key.is_some() { 1 } else { 0 };
                            if s.write_all(&hdr).await.is_ok() {
                                uni_opt = Some(s);
                            } else {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                if let Some(ref mut s) = uni_opt {
                    let mut framed = Vec::with_capacity(4 + wire_body.len());
                    framed.extend_from_slice(&(wire_body.len() as u32).to_be_bytes());
                    framed.extend_from_slice(&wire_body);
                    if s.write_all(&framed).await.is_err() {
                        break;
                    }
                }
            }
        });

        // Task 3b: QUIC Uni-Stream screen video reader
        let mgr_vrx = self.clone();
        let gid_vrx = group_id.to_owned();
        let rid_vrx = room_id.to_owned();
        let pid_vrx = peer_node_id.to_owned();
        let peer_acct_vrx = peer_account_id.clone();
        let peer_name_vrx = display_name.clone();
        let self_id_vrx = self_node_id.clone();
        let self_acct_vrx = self_account_id.clone();
        let conn_vrx = conn.clone();
        let video_reader_task = tokio::spawn(async move {
            while let Ok(mut uni) = conn_vrx.accept_uni().await {
                let mut hdr = [0u8; 17];
                if uni.read_exact(&mut hdr).await.is_err() {
                    continue;
                }
                if hdr[0..16] != room_hash {
                    continue;
                }
                let encrypted = hdr[16] != 0;
                loop {
                    let mut len_buf = [0u8; 4];
                    if uni.read_exact(&mut len_buf).await.is_err() {
                        break;
                    }
                    let frame_len = u32::from_be_bytes(len_buf) as usize;
                    if frame_len == 0 || frame_len > MAX_SCREEN_FRAME_BYTES + 64 {
                        break;
                    }
                    let mut wire = vec![0u8; frame_len];
                    if uni.read_exact(&mut wire).await.is_err() {
                        break;
                    }
                    let Ok(raw_avsc) =
                        decrypt_screen_wire_frame(&wire, &room_hash, encrypted, e2ee_key.as_ref())
                    else {
                        continue;
                    };
                    let Some(vhdr) = parse_screen_video_header(&raw_avsc) else {
                        continue;
                    };
                    let local_txs = {
                        let mut guard = mgr_vrx.rooms.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(room) = guard.get_mut(&gid_vrx) else {
                            break;
                        };
                        if room.room_id != rid_vrx {
                            break;
                        }
                        room.last_activity_at = Instant::now();
                        let mut state_updated = false;
                        match room.screen_share.as_mut() {
                            Some(st) if st.sharer_node_id == pid_vrx => {
                                if st.width != vhdr.width
                                    || st.height != vhdr.height
                                    || st.codec != vhdr.codec
                                {
                                    st.width = vhdr.width;
                                    st.height = vhdr.height;
                                    st.codec = vhdr.codec;
                                    state_updated = true;
                                }
                            }
                            None => {
                                room.screen_share = Some(GroupScreenShareState {
                                    sharer_node_id: pid_vrx.clone(),
                                    sharer_account_id: peer_acct_vrx.clone(),
                                    sharer_name: peer_name_vrx.clone(),
                                    sharer_client_id: None,
                                    width: vhdr.width,
                                    height: vhdr.height,
                                    codec: vhdr.codec,
                                    started_at: Utc::now(),
                                });
                                state_updated = true;
                            }
                            _ => {}
                        }
                        if vhdr.is_keyframe {
                            room.last_screen_keyframe = Some(raw_avsc.clone());
                        }
                        if state_updated {
                            room.broadcast_state(&self_id_vrx, self_acct_vrx.as_deref());
                        }
                        room.local_clients
                            .values()
                            .map(|c| c.out_tx.clone())
                            .collect::<Vec<_>>()
                    };
                    for tx in local_txs {
                        let _ = tx.try_send(LocalClientOutMsg::ScreenVideo(raw_avsc.clone()));
                    }
                }
            }
        });

        // Task 4: QUIC Datagram audio reader (hot path, zero head-of-line blocking)
        let mgr_dg = self.clone();
        let gid_dg = group_id.to_owned();
        let rid_dg = room_id.to_owned();
        let pid_dg = peer_node_id.to_owned();
        let conn_dg = conn.clone();
        tokio::spawn(async move {
            loop {
                let dgram = match conn_dg.read_datagram().await {
                    Ok(bytes) => bytes,
                    Err(_) => break,
                };
                let Ok(pkt) = VoiceAudioPacket::decode_datagram(&dgram, e2ee_key.as_ref()) else {
                    continue;
                };
                if pkt.room_hash != room_hash {
                    continue;
                }
                let lvl = rms_u16_to_level(pkt.rms_level);
                let mut guard = mgr_dg.rooms.lock().unwrap_or_else(|e| e.into_inner());
                let Some(room) = guard.get_mut(&gid_dg) else {
                    break;
                };
                if room.room_id != rid_dg {
                    break;
                }
                room.last_activity_at = Instant::now();
                if let Some(link) = room.remote_peers.get_mut(&pid_dg) {
                    link.level = lvl;
                    if lvl >= SPEAKING_RMS_THRESHOLD {
                        link.last_spoke_at = Some(Instant::now());
                    }
                    while link.downlink_queue.len() >= MAX_JITTER_FRAMES {
                        link.downlink_queue.pop_front();
                    }
                    link.downlink_queue.push_back(pkt.pcm);
                }
            }

            writer_task.abort();
            ctrl_reader.abort();
            video_writer_task.abort();
            video_reader_task.abort();

            let self_id = mgr_dg.self_identity().await;
            let mut guard = mgr_dg.rooms.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = guard.get_mut(&gid_dg) {
                if room.room_id == rid_dg {
                    // Only remove if this exact connection is still the active one.
                    let is_same = room
                        .remote_peers
                        .get(&pid_dg)
                        .is_some_and(|l| l.conn.stable_id() == conn_dg.stable_id());
                    if is_same {
                        room.remote_peers.remove(&pid_dg);
                        if room
                            .screen_share
                            .as_ref()
                            .is_some_and(|s| s.sharer_node_id == pid_dg)
                        {
                            room.screen_share = None;
                            room.last_screen_keyframe = None;
                        }
                        room.broadcast_state(&self_id.node_id, self_id.account_id.as_deref());
                    }
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // Hub Group Signal Ingestion (`voice.call.signal`)
    // -----------------------------------------------------------------------

    pub async fn ingest_signal_event(&self, group_id: &str, ev: &GroupEventView) {
        if ev.kind != EVENT_VOICE_CALL_SIGNAL {
            return;
        }
        // Deduplicate already-processed event seq per group.
        {
            let mut seen = self.processed_seqs.lock().unwrap_or_else(|e| e.into_inner());
            let prev = seen.get(group_id).copied().unwrap_or(0);
            if ev.seq > 0 && ev.seq <= prev {
                return;
            }
            if ev.seq > 0 {
                seen.insert(group_id.to_owned(), ev.seq);
            }
        }

        // Ignore stale signals older than 10 minutes (e.g., historical catch-up on startup).
        if let Ok(ts) = DateTime::parse_from_rfc3339(&ev.created_at) {
            let age = Utc::now().signed_duration_since(ts.with_timezone(&Utc));
            if age > chrono::Duration::minutes(10) {
                return;
            }
        }

        let Some(action) = ev.payload.get("action").and_then(Value::as_str) else {
            return;
        };
        let Some(room_id) = ev.payload.get("room_id").and_then(Value::as_str) else {
            return;
        };
        let self_id = self.self_identity_with_members(group_id, None).await;
        let self_node_id = self_id.node_id;
        let self_account_id = self_id.account_id;
        let group_name = ev
            .payload
            .get("group_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| group_id.to_owned());
        let resolved_group_name = if group_name == group_id {
            self.groups.resolve_group_name_or_id(group_id).await
        } else {
            group_name
        };
        let e2ee_key = self.resolve_e2ee_key(group_id);

        let mut should_ring: Option<(String, String, u32)> = None;
        let mut peer_to_dial: Option<String> = None;
        let mut cancel_ring_call: Option<(String, &'static str)> = None;
        let mut notify_preview: Option<String> = None;

        {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            match action {
                "start" => {
                    let initiator_node_id = ev
                        .payload
                        .get("initiator_node_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_node_id)
                        .to_owned();
                    let initiator_account_id = normalize_non_empty(
                        ev.payload
                            .get("initiator_account_id")
                            .and_then(Value::as_str),
                    );
                    let initiator_name = ev
                        .payload
                        .get("initiator_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_name)
                        .to_owned();
                    let invited_accounts: Vec<String> = ev
                        .payload
                        .get("invited_account_ids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let invited_account_names: HashMap<String, String> = ev
                        .payload
                        .get("invited_account_names")
                        .and_then(Value::as_object)
                        .map(|obj| {
                            obj.iter()
                                .filter_map(|(k, v)| {
                                    v.as_str().map(|s| (k.clone(), s.trim().to_owned()))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let invited_nodes: Vec<String> = ev
                        .payload
                        .get("invited_node_ids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();

                    let room = guard
                        .entry(group_id.to_owned())
                        .or_insert_with(|| GroupVoiceRoom {
                            group_id: group_id.to_owned(),
                            group_name: resolved_group_name.clone(),
                            room_id: room_id.to_owned(),
                            room_hash: room_id_hash16(room_id),
                            initiator_node_id: initiator_node_id.clone(),
                            initiator_account_id: initiator_account_id.clone(),
                            initiator_name: initiator_name.clone(),
                            started_at: Utc::now(),
                            e2ee_key,
                            participants: HashMap::new(),
                            local_clients: HashMap::new(),
                            remote_peers: HashMap::new(),
                            agent_channels: HashMap::new(),
                            dialing_peers: HashSet::new(),
                            mixer_running: false,
                            tx_seq: 0,
                            ring_call_id: None,
                            last_activity_at: Instant::now(),
                            screen_share: None,
                            last_screen_keyframe: None,
                        });

                    if room.room_id != room_id {
                        room.room_id = room_id.to_owned();
                        room.room_hash = room_id_hash16(room_id);
                        room.initiator_node_id = initiator_node_id.clone();
                        room.initiator_account_id = initiator_account_id.clone();
                        room.initiator_name = initiator_name.clone();
                        room.started_at = Utc::now();
                        room.participants.clear();
                    }
                    room.last_activity_at = Instant::now();
                    if let Some(aid) = initiator_account_id.as_deref() {
                        room.clear_non_joined_for_account(aid);
                    }
                    room.participants.insert(
                        initiator_node_id.clone(),
                        KnownParticipant {
                            node_id: initiator_node_id.clone(),
                            account_id: initiator_account_id.clone(),
                            display_name: initiator_name.clone(),
                            kind: VoiceParticipantKind::Human,
                            agent_id: None,
                            status: VoiceParticipantStatus::Joined,
                            muted: false,
                        },
                    );
                    if !invited_accounts.is_empty() {
                        for acc in &invited_accounts {
                            if room.has_joined_account(acc) {
                                continue;
                            }
                            let key = account_participant_key(acc);
                            let label = invited_account_names
                                .get(acc)
                                .filter(|s| !s.is_empty())
                                .cloned()
                                .unwrap_or_else(|| acc.chars().take(10).collect());
                            room.participants
                                .entry(key)
                                .or_insert_with(|| KnownParticipant {
                                    node_id: String::new(),
                                    account_id: Some(acc.clone()),
                                    display_name: label,
                                    kind: VoiceParticipantKind::Human,
                                    agent_id: None,
                                    status: VoiceParticipantStatus::Ringing,
                                    muted: false,
                                });
                        }
                    } else {
                        for inv in &invited_nodes {
                            room.participants
                                .entry(inv.clone())
                                .or_insert_with(|| KnownParticipant {
                                    node_id: inv.clone(),
                                    account_id: None,
                                    display_name: inv.chars().take(10).collect(),
                                    kind: VoiceParticipantKind::Human,
                                    agent_id: None,
                                    status: VoiceParticipantStatus::Ringing,
                                    muted: false,
                                });
                        }
                    }

                    let invited_me = should_ring_for_voice_invite(
                        &self_node_id,
                        self_account_id.as_deref(),
                        &ev.sender_node_id,
                        initiator_account_id.as_deref(),
                        &invited_accounts,
                        &invited_nodes,
                    );
                    if invited_me && room.local_clients.is_empty() && room.ring_call_id.is_none() {
                        let count = room
                            .participants
                            .values()
                            .filter(|p| p.status == VoiceParticipantStatus::Joined)
                            .count()
                            .max(1) as u32;
                        should_ring =
                            Some((initiator_name.clone(), resolved_group_name.clone(), count));
                    }
                    if !room.local_clients.is_empty() && initiator_node_id != self_node_id {
                        peer_to_dial = Some(initiator_node_id);
                    }
                    room.broadcast_state(&self_node_id, self_account_id.as_deref());
                    notify_preview = Some(format!("{initiator_name} 发起了语音通话"));
                }
                "invite" => {
                    let inviter_account_id = normalize_non_empty(
                        ev.payload
                            .get("inviter_account_id")
                            .and_then(Value::as_str),
                    );
                    let inviter_name = ev
                        .payload
                        .get("inviter_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_name)
                        .to_owned();
                    let invited_accounts: Vec<String> = ev
                        .payload
                        .get("invited_account_ids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let invited_account_names: HashMap<String, String> = ev
                        .payload
                        .get("invited_account_names")
                        .and_then(Value::as_object)
                        .map(|obj| {
                            obj.iter()
                                .filter_map(|(k, v)| {
                                    v.as_str().map(|s| (k.clone(), s.trim().to_owned()))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let invited_nodes: Vec<String> = ev
                        .payload
                        .get("invited_node_ids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();

                    let room = guard
                        .entry(group_id.to_owned())
                        .or_insert_with(|| GroupVoiceRoom {
                            group_id: group_id.to_owned(),
                            group_name: resolved_group_name.clone(),
                            room_id: room_id.to_owned(),
                            room_hash: room_id_hash16(room_id),
                            initiator_node_id: ev.sender_node_id.clone(),
                            initiator_account_id: inviter_account_id.clone(),
                            initiator_name: inviter_name.clone(),
                            started_at: Utc::now(),
                            e2ee_key,
                            participants: HashMap::new(),
                            local_clients: HashMap::new(),
                            remote_peers: HashMap::new(),
                            agent_channels: HashMap::new(),
                            dialing_peers: HashSet::new(),
                            mixer_running: false,
                            tx_seq: 0,
                            ring_call_id: None,
                            last_activity_at: Instant::now(),
                            screen_share: None,
                            last_screen_keyframe: None,
                        });
                    if room.room_id == room_id {
                        room.last_activity_at = Instant::now();
                        if !invited_accounts.is_empty() {
                            for acc in &invited_accounts {
                                if room.has_joined_account(acc) {
                                    continue;
                                }
                                let key = account_participant_key(acc);
                                let label = invited_account_names
                                    .get(acc)
                                    .filter(|s| !s.is_empty())
                                    .cloned()
                                    .unwrap_or_else(|| acc.chars().take(10).collect());
                                room.participants
                                    .entry(key)
                                    .and_modify(|p| {
                                        if p.status == VoiceParticipantStatus::Declined {
                                            p.status = VoiceParticipantStatus::Ringing;
                                        }
                                    })
                                    .or_insert_with(|| KnownParticipant {
                                        node_id: String::new(),
                                        account_id: Some(acc.clone()),
                                        display_name: label,
                                        kind: VoiceParticipantKind::Human,
                                        agent_id: None,
                                        status: VoiceParticipantStatus::Ringing,
                                        muted: false,
                                    });
                            }
                        } else {
                            for inv in &invited_nodes {
                                room.participants
                                    .entry(inv.clone())
                                    .or_insert_with(|| KnownParticipant {
                                        node_id: inv.clone(),
                                        account_id: None,
                                        display_name: inv.chars().take(10).collect(),
                                        kind: VoiceParticipantKind::Human,
                                        agent_id: None,
                                        status: VoiceParticipantStatus::Ringing,
                                        muted: false,
                                    });
                            }
                        }
                        let invited_me = should_ring_for_voice_invite(
                            &self_node_id,
                            self_account_id.as_deref(),
                            &ev.sender_node_id,
                            inviter_account_id.as_deref(),
                            &invited_accounts,
                            &invited_nodes,
                        );
                        if invited_me && room.local_clients.is_empty() && room.ring_call_id.is_none()
                        {
                            let count = room
                                .participants
                                .values()
                                .filter(|p| p.status == VoiceParticipantStatus::Joined)
                                .count()
                                .max(1) as u32;
                            should_ring = Some((inviter_name, resolved_group_name.clone(), count));
                        }
                        room.broadcast_state(&self_node_id, self_account_id.as_deref());
                    }
                }
                "join" => {
                    let node_id = ev
                        .payload
                        .get("node_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_node_id)
                        .to_owned();
                    let account_id = normalize_non_empty(
                        ev.payload.get("account_id").and_then(Value::as_str),
                    );
                    let display_name = ev
                        .payload
                        .get("display_name")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_name)
                        .to_owned();
                    let muted = ev
                        .payload
                        .get("muted")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(room) = guard.get_mut(group_id) {
                        if room.room_id == room_id {
                            room.last_activity_at = Instant::now();
                            if let Some(aid) = account_id.as_deref() {
                                room.clear_non_joined_for_account(aid);
                            }
                            room.participants.insert(
                                node_id.clone(),
                                KnownParticipant {
                                    node_id: node_id.clone(),
                                    account_id: account_id.clone(),
                                    display_name,
                                    kind: VoiceParticipantKind::Human,
                                    agent_id: None,
                                    status: VoiceParticipantStatus::Joined,
                                    muted,
                                },
                            );
                            // WeChat-style cross-device sync: if another device under our own
                            // account answered, immediately stop ringing on this node.
                            if node_id != self_node_id
                                && self_account_id.is_some()
                                && account_id.as_deref() == self_account_id.as_deref()
                            {
                                if let Some(cid) = room.ring_call_id.take() {
                                    cancel_ring_call = Some((cid, "answered_elsewhere"));
                                }
                            }
                            if !room.local_clients.is_empty() && node_id != self_node_id {
                                peer_to_dial = Some(node_id);
                            }
                            room.broadcast_state(&self_node_id, self_account_id.as_deref());
                            let cnt = room
                                .participants
                                .values()
                                .filter(|p| p.status == VoiceParticipantStatus::Joined)
                                .count();
                            notify_preview = Some(format!("{cnt} 人正在语音通话"));
                        }
                    }
                }
                "state" => {
                    let node_id = ev
                        .payload
                        .get("node_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_node_id);
                    let muted = ev
                        .payload
                        .get("muted")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if let Some(room) = guard.get_mut(group_id) {
                        if room.room_id == room_id {
                            if let Some(p) = room.participants.get_mut(node_id) {
                                p.muted = muted;
                                room.broadcast_state(&self_node_id, self_account_id.as_deref());
                            }
                        }
                    }
                }
                "decline" => {
                    let node_id = ev
                        .payload
                        .get("node_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_node_id);
                    let account_id = normalize_non_empty(
                        ev.payload.get("account_id").and_then(Value::as_str),
                    );
                    if let Some(room) = guard.get_mut(group_id) {
                        if room.room_id == room_id {
                            room.mark_declined_for_account_or_node(node_id, account_id.as_deref());
                            // WeChat-style cross-device sync: if another device under our own
                            // account declined, immediately dismiss the ringing alert here too.
                            if node_id != self_node_id
                                && self_account_id.is_some()
                                && account_id.as_deref() == self_account_id.as_deref()
                            {
                                if let Some(cid) = room.ring_call_id.take() {
                                    cancel_ring_call = Some((cid, "declined_elsewhere"));
                                }
                            }
                            room.broadcast_state(&self_node_id, self_account_id.as_deref());
                        }
                    }
                }
                "leave" => {
                    let node_id = ev
                        .payload
                        .get("node_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&ev.sender_node_id);
                    if let Some(room) = guard.get_mut(group_id) {
                        if room.room_id == room_id {
                            room.participants.remove(node_id);
                            if let Some(link) = room.remote_peers.remove(node_id) {
                                link.conn.close(0u32.into(), b"peer left");
                            }
                            if room
                                .screen_share
                                .as_ref()
                                .is_some_and(|s| s.sharer_node_id == node_id)
                            {
                                room.screen_share = None;
                                room.last_screen_keyframe = None;
                            }
                            if !room.has_any_joined() {
                                if let Some(cid) = room.ring_call_id.take() {
                                    cancel_ring_call = Some((cid, "room_ended"));
                                }
                                guard.remove(group_id);
                                notify_preview = Some("语音通话已结束".into());
                            } else {
                                room.broadcast_state(&self_node_id, self_account_id.as_deref());
                            }
                        }
                    }
                }
                "end" => {
                    if let Some(mut room) = guard.remove(group_id) {
                        if let Some(cid) = room.ring_call_id.take() {
                            cancel_ring_call = Some((cid, "room_ended"));
                        }
                        for (_, link) in room.remote_peers.drain() {
                            link.conn.close(0u32.into(), b"room ended");
                        }
                        for slot in room.local_clients.values() {
                            let _ = slot.out_tx.try_send(LocalClientOutMsg::RoomEnded {
                                room_id: room.room_id.clone(),
                                reason: "语音通话已结束".into(),
                            });
                        }
                        notify_preview = Some("语音通话已结束".into());
                    }
                }
                _ => {}
            }
        }

        if let Some((call_id, reason)) = cancel_ring_call {
            let _ = self.bus.respond_voice_call(
                &call_id,
                VoiceCallStatus::Cancelled,
                Some(reason.to_owned()),
            );
        }

        if let Some((caller_name, gname, participant_count)) = should_ring {
            let invite = self.bus.initiate_voice_call(NewVoiceCall {
                kind: VoiceCallKind::Group,
                agent_id: format!("group:{group_id}"),
                agent_name: gname.clone(),
                session_id: format!("group:{group_id}"),
                reason: format!("{caller_name} 邀请你加入群语音通话"),
                opening_line: String::new(),
                urgency: VoiceCallUrgency::Normal,
                timeout_secs: DEFAULT_CALL_TIMEOUT_SECS,
                group_id: Some(group_id.to_owned()),
                group_name: Some(gname),
                room_id: Some(room_id.to_owned()),
                participant_count: Some(participant_count),
            });
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = guard.get_mut(group_id) {
                if room.room_id == room_id && room.local_clients.is_empty() {
                    room.ring_call_id = Some(invite.call_id);
                }
            }
        }

        if let Some(pid) = peer_to_dial {
            self.ensure_peer_p2p_connection(group_id, room_id, &pid);
        }

        self.groups
            .emit_voice_room_signal(group_id, Some(resolved_group_name), notify_preview);
    }

    async fn prune_stale_rooms(&self) {
        let mut removed: Vec<(String, Option<String>)> = Vec::new();
        {
            let mut guard = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            let stale_keys: Vec<String> = guard
                .iter()
                .filter(|(_, r)| {
                    r.local_clients.is_empty()
                        && r.last_activity_at.elapsed() > Duration::from_secs(5 * 60)
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in stale_keys {
                if let Some(mut room) = guard.remove(&k) {
                    removed.push((k, room.ring_call_id.take()));
                }
            }
        }
        for (gid, call_id) in removed {
            if let Some(cid) = call_id {
                let _ = self.bus.respond_voice_call(
                    &cid,
                    VoiceCallStatus::Missed,
                    Some("timeout".into()),
                );
            }
            self.groups.emit_voice_room_signal(&gid, None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ima_adpcm_roundtrip_preserves_1khz_sine_wave_quality() {
        let mut src = Vec::with_capacity(GROUP_VOICE_FRAME_SAMPLES);
        for i in 0..GROUP_VOICE_FRAME_SAMPLES {
            let t = i as f64 / GROUP_VOICE_SAMPLE_RATE as f64;
            let val = (2.0 * std::f64::consts::PI * 1000.0 * t).sin() * 16000.0;
            src.push(val as i16);
        }
        let encoded = encode_ima_adpcm(&src);
        assert_eq!(encoded.len(), 4 + (GROUP_VOICE_FRAME_SAMPLES - 1).div_ceil(2));
        let decoded = decode_ima_adpcm(&encoded, src.len());
        assert_eq!(decoded.len(), src.len());

        let sig_power: f64 = src.iter().map(|&s| (s as f64).powi(2)).sum();
        let err_power: f64 = src
            .iter()
            .zip(decoded.iter())
            .map(|(&a, &b)| ((a as f64) - (b as f64)).powi(2))
            .sum();
        let snr_db = 10.0 * (sig_power / err_power.max(1.0)).log10();
        assert!(
            snr_db > 25.0,
            "expected IMA-ADPCM SNR > 25 dB for 1kHz sine, got {snr_db:.2} dB"
        );
    }

    #[test]
    fn voice_packet_roundtrip_plain_and_e2ee_and_rejects_tamper() {
        let pcm: Vec<i16> = (0..GROUP_VOICE_FRAME_SAMPLES)
            .map(|i| ((i as f32 * 0.25).sin() * 12000.0) as i16)
            .collect();
        let pkt = VoiceAudioPacket {
            room_hash: room_id_hash16("gv-room-123"),
            seq: 42,
            timestamp_ms: 840,
            rms_level: compute_pcm_rms_u16(&pcm),
            pcm: pcm.clone(),
        };

        // Plaintext mode (still inside iroh QUIC TLS 1.3)
        let plain_bytes = pkt.encode_datagram(None).expect("plain encode");
        assert!(plain_bytes.len() < 256, "datagram must stay tiny for MTU");
        let plain_dec = VoiceAudioPacket::decode_datagram(&plain_bytes, None).expect("plain decode");
        assert_eq!(plain_dec.seq, 42);
        assert_eq!(plain_dec.room_hash, pkt.room_hash);
        assert_eq!(plain_dec.pcm.len(), GROUP_VOICE_FRAME_SAMPLES);

        // E2EE AES-256-GCM mode
        let key = [0x5Au8; 32];
        let enc_bytes = pkt.encode_datagram(Some(&key)).expect("e2ee encode");
        assert!(
            VoiceAudioPacket::decode_datagram(&enc_bytes, None).is_err(),
            "missing key must fail closed"
        );
        let enc_dec = VoiceAudioPacket::decode_datagram(&enc_bytes, Some(&key)).expect("e2ee decode");
        assert_eq!(enc_dec.seq, 42);
        assert_eq!(enc_dec.pcm.len(), GROUP_VOICE_FRAME_SAMPLES);

        // Tampered header AAD must be rejected
        let mut tampered = enc_bytes.to_vec();
        tampered[23] ^= 0x01;
        assert!(VoiceAudioPacket::decode_datagram(&tampered, Some(&key)).is_err());

        // Identical packets with same (room_hash, seq) must use unique random nonces
        let enc_bytes_2 = pkt.encode_datagram(Some(&key)).expect("e2ee encode 2");
        assert_ne!(
            enc_bytes.as_ref(),
            enc_bytes_2.as_ref(),
            "voice E2EE packets must not reuse AES-GCM nonces across calls/speakers"
        );
        assert!(VoiceAudioPacket::decode_datagram(&enc_bytes_2, Some(&key)).is_ok());

        // URL_SAFE_NO_PAD group keys generated by groups::generate_group_key_b64 must decode
        let generated_key_b64 = crate::groups::generate_group_key_b64();
        assert!(
            decode_group_key_bytes(&generated_key_b64).is_some(),
            "decode_group_key_bytes must accept URL_SAFE_NO_PAD keys from groups.rs"
        );
        let std_key_b64 = B64_STD.encode(key);
        assert_eq!(decode_group_key_bytes(&std_key_b64), Some(key));

        // Screen share E2EE must use unique random nonces even with wire_seq=0
        let raw_avsc = b"AVSC\x01\x02\x01\x00\x00\x10\x00\x10\x00\x00\x00\x01payload";
        let s1 = encrypt_screen_wire_frame(raw_avsc, &pkt.room_hash, Some(&key), 0).unwrap();
        let s2 = encrypt_screen_wire_frame(raw_avsc, &pkt.room_hash, Some(&key), 0).unwrap();
        assert_ne!(&s1[..12], &s2[..12], "screen E2EE frames must not reuse nonces");
        assert_eq!(
            decrypt_screen_wire_frame(&s1, &pkt.room_hash, true, Some(&key)).unwrap(),
            raw_avsc
        );
        assert_eq!(
            decrypt_screen_wire_frame(&s2, &pkt.room_hash, true, Some(&key)).unwrap(),
            raw_avsc
        );
    }

    #[test]
    fn mix_pcm_frames_soft_clips_without_wraparound() {
        let a = vec![28000i16; 320];
        let b = vec![28000i16; 320];
        let mixed = mix_pcm_frames(&[&a, &b], 320);
        assert_eq!(mixed.len(), 320);
        assert!(mixed.iter().all(|&s| s > 27000 && s <= 32767));
    }

    fn make_member(
        node_id: &str,
        account_id: &str,
        handle: Option<&str>,
        device_name: &str,
        online: bool,
    ) -> GroupMemberView {
        GroupMemberView {
            group_id: "grp_test".to_owned(),
            node_id: node_id.to_owned(),
            account_id: account_id.to_owned(),
            account_handle: handle.map(ToOwned::to_owned),
            device_name: device_name.to_owned(),
            role: astmora_mesh::proto::GroupMemberRole::Member,
            speak_policy: astmora_mesh::proto::GroupSpeakPolicy::MentionOnly,
            capabilities: Default::default(),
            online,
            joined_at: "2026-12-12T00:00:00Z".to_owned(),
            last_seen_at: "2026-12-12T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn resolve_account_invites_excludes_self_devices_and_expands_target_account_nodes() {
        let self_id = SelfVoiceIdentity {
            node_id: "node-maxen-pc".to_owned(),
            device_name: "Maxen-PC".to_owned(),
            account_id: Some("acct-maxen".to_owned()),
            account_handle: Some("maxenlin@qq.com".to_owned()),
        };
        let members = vec![
            make_member("node-maxen-pc", "acct-maxen", Some("maxenlin@qq.com"), "Maxen-PC", true),
            make_member("node-maxen-srv", "acct-maxen", Some("maxenlin@qq.com"), "home-server", true),
            make_member("node-alice-mac", "acct-alice", Some("alice@example.com"), "Alice-Mac", true),
            make_member("node-alice-srv", "acct-alice", Some("alice@example.com"), "Alice-Server", true),
        ];

        // Even if caller passes self account or self's other machine, they must be excluded;
        // inviting Alice by account_id must expand to ALL of Alice's devices.
        let resolved = resolve_account_invite_targets(
            &self_id,
            &members,
            vec!["acct-maxen".into(), "acct-alice".into()],
            vec!["node-maxen-srv".into()],
        );
        assert_eq!(resolved.account_ids, vec!["acct-alice".to_owned()]);
        assert_eq!(
            resolved.account_names.get("acct-alice").map(String::as_str),
            Some("alice@example.com")
        );
        assert_eq!(
            resolved.node_ids,
            vec!["node-alice-mac".to_owned(), "node-alice-srv".to_owned()]
        );

        // Legacy client sending only one of Alice's node_ids still resolves to Alice's account
        // and expands to wake both of Alice's devices.
        let legacy = resolve_account_invite_targets(
            &self_id,
            &members,
            vec![],
            vec!["node-alice-mac".into(), "node-maxen-srv".into()],
        );
        assert_eq!(legacy.account_ids, vec!["acct-alice".to_owned()]);
        assert_eq!(
            legacy.node_ids,
            vec!["node-alice-mac".to_owned(), "node-alice-srv".to_owned()]
        );
    }

    #[test]
    fn should_ring_wakes_all_devices_of_invited_account_and_never_rings_initiator_account() {
        // Same account as initiator (different machine) must NEVER ring.
        assert!(!should_ring_for_voice_invite(
            "node-maxen-srv",
            Some("acct-maxen"),
            "node-maxen-pc",
            Some("acct-maxen"),
            &["acct-alice".into()],
            &["node-maxen-srv".into()],
        ));

        // Any device under invited account (e.g. both desktop and phone-backing server) must ring.
        assert!(should_ring_for_voice_invite(
            "node-alice-mac",
            Some("acct-alice"),
            "node-maxen-pc",
            Some("acct-maxen"),
            &["acct-alice".into()],
            &[],
        ));
        assert!(should_ring_for_voice_invite(
            "node-alice-srv",
            Some("acct-alice"),
            "node-maxen-pc",
            Some("acct-maxen"),
            &["acct-alice".into()],
            &[],
        ));

        // Uninvited third account does not ring.
        assert!(!should_ring_for_voice_invite(
            "node-bob-pc",
            Some("acct-bob"),
            "node-maxen-pc",
            Some("acct-maxen"),
            &["acct-alice".into()],
            &["node-alice-mac".into()],
        ));

        // Legacy caller (no invited_account_ids) falls back to node_id matching.
        assert!(should_ring_for_voice_invite(
            "node-alice-mac",
            Some("acct-alice"),
            "node-maxen-pc",
            None,
            &[],
            &["node-alice-mac".into()],
        ));
    }

    #[test]
    fn screen_video_header_and_e2ee_roundtrip() {
        let mut frame = Vec::with_capacity(SCREEN_FRAME_HEADER_LEN + 64);
        frame.extend_from_slice(&SCREEN_FRAME_MAGIC);
        frame.push(SCREEN_FRAME_VERSION);
        frame.push(SCREEN_CODEC_H264);
        frame.push(SCREEN_FLAG_KEYFRAME);
        frame.push(0);
        frame.extend_from_slice(&1280u16.to_be_bytes());
        frame.extend_from_slice(&720u16.to_be_bytes());
        frame.extend_from_slice(&7u32.to_be_bytes());
        frame.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1F]);

        let hdr = parse_screen_video_header(&frame).expect("valid screen frame");
        assert_eq!(hdr.codec, SCREEN_CODEC_H264);
        assert!(hdr.is_keyframe);
        assert_eq!(hdr.width, 1280);
        assert_eq!(hdr.height, 720);
        assert_eq!(hdr.seq, 7);

        // Plain PCM16 audio frame must never be misclassified as AVSC screen video
        let pcm_bytes = vec![0u8; 640];
        assert!(!is_screen_video_frame(&pcm_bytes));

        // E2EE roundtrip & tamper rejection
        let rh = room_id_hash16("gv-screen-room");
        let key = [0xA5u8; 32];
        let enc = encrypt_screen_wire_frame(&frame, &rh, Some(&key), 1).expect("enc");
        let dec = decrypt_screen_wire_frame(&enc, &rh, true, Some(&key)).expect("dec");
        assert_eq!(dec, frame);
        let mut tampered = enc.clone();
        tampered[15] ^= 0xFF;
        assert!(decrypt_screen_wire_frame(&tampered, &rh, true, Some(&key)).is_err());
    }
}
