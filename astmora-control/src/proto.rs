//! Wire protocol for `/astmora/control/1` over `astmora-mesh` QUIC bi-streams
//! (and WebSocket bridge to Astmora Workbench clients).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Control frame type tags for length-prefixed framing (`[tag: u8][len: u32 BE][payload]`).
pub const FRAME_RPC_REQ: u8 = 0x01;
pub const FRAME_RPC_RESP: u8 = 0x02;
/// Optional signed ticket authentication frame sent before `FRAME_RPC_REQ` or `FRAME_STREAM_START`
/// for standalone invite-code remote control sessions.
pub const FRAME_CONTROL_AUTH: u8 = 0x03;
pub const FRAME_STREAM_START: u8 = 0x10;
pub const FRAME_STREAM_META: u8 = 0x11;
pub const FRAME_VIDEO_H264: u8 = 0x12;
pub const FRAME_IMAGE_FALLBACK: u8 = 0x13;
pub const FRAME_STREAM_CMD: u8 = 0x14;
pub const FRAME_STREAM_EVENT: u8 = 0x15;
pub const FRAME_AUDIO_PCM: u8 = 0x16;
/// Lossless RGB 4:4:4 static-frame PNG refinement overlay sent asynchronously after the desktop
/// settles so colored text & IDE code achieve pixel-exact clarity beyond YUV 4:2:0 / RDP AVC444.
pub const FRAME_VIDEO_REFINE: u8 = 0x17;

/// Binary WebSocket prefix byte sent to browser WebCodecs viewers for H.264 Annex-B frames.
/// Layout: `[0x02][flags: u8][width: u16 BE][height: u16 BE][pts_us: u64 BE][annex_b_h264...]`
/// (Distinct from raw JPEG `0xFF 0xD8` and raw PNG `0x89 0x50` so a single WS carries both cleanly!)
pub const WS_BIN_H264_MAGIC: u8 = 0x02;
pub const VIDEO_FLAG_KEYFRAME: u8 = 0x01;
/// Set on duplicate keepalive H.264 frames emitted while desktop pixels have not changed so the
/// viewer can keep an active lossless RGB 4:4:4 static refinement overlay visible without blinking.
pub const VIDEO_FLAG_KEEPALIVE: u8 = 0x02;
pub const H264_HEADER_BYTES: usize = 1 + 1 + 2 + 2 + 8;

/// Binary WebSocket prefix byte for asynchronous lossless RGB 4:4:4 static-frame refinement.
/// Layout: `[0x04][flags: u8][width: u16 BE][height: u16 BE][pts_us: u64 BE][payload...]`
/// - `flags == 0x00` (`REFINE_FLAG_FULL_PNG`): payload is full-frame PNG bytes.
/// - `flags == 0x01` (`REFINE_FLAG_TILE_PATCH`): payload is `[x: u16 BE][y: u16 BE][rw: u16 BE][rh: u16 BE][png_bytes...]`
///   and `pts_us` carries the monotonic host dirty-grid snapshot sequence (`seq`).
pub const WS_BIN_REFINE_MAGIC: u8 = 0x04;
pub const REFINE_FLAG_FULL_PNG: u8 = 0x00;
pub const REFINE_FLAG_TILE_PATCH: u8 = 0x01;
pub const REFINE_HEADER_BYTES: usize = 1 + 1 + 2 + 2 + 8;
pub const REFINE_TILE_RECT_BYTES: usize = 8;

/// Binary WebSocket prefix byte sent to viewers for live PCM16LE remote audio frames.
/// Layout: `[0x03][codec: u8 (1=pcm16le)][channels: u8][reserved: u8][sample_rate: u32 BE][pts_us: u64 BE][pcm_le...]`
pub const WS_BIN_AUDIO_MAGIC: u8 = 0x03;
pub const AUDIO_CODEC_PCM16LE: u8 = 0x01;
pub const AUDIO_HEADER_BYTES: usize = 1 + 1 + 1 + 1 + 4 + 8;

/// Binary WebRTC DataChannel chunk envelope prefix for binary payloads > 15 KiB.
/// Layout: `[0x05][msg_id: u32 BE][chunk_idx: u16 BE][chunk_total: u16 BE][chunk_bytes...]`
pub const WEBRTC_CHUNK_MAGIC: u8 = 0x05;
pub const WEBRTC_CHUNK_HEADER_BYTES: usize = 1 + 4 + 2 + 2;
pub const WEBRTC_MAX_CHUNK_PAYLOAD: usize = 15_360;

/// Maximum accepted wire frame payload size (24 MiB; covers 4K keyframes and screenshots).
pub const MAX_CONTROL_FRAME_BYTES: usize = 24 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ControlProtoError {
    #[error("control frame exceeds maximum size ({0} bytes)")]
    FrameTooLarge(usize),
    #[error("invalid control frame header")]
    InvalidHeader,
    #[error("unexpected end of stream")]
    Eof,
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlDeviceInfo {
    pub platform: String,
    pub kind: String,
    pub actions: Vec<String>,
    pub h264_supported: bool,
    pub uia_supported: bool,
    #[serde(default)]
    pub displays: Value,
    #[serde(default)]
    pub control_state: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlRpcRequest {
    pub action: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub ai: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlRpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ControlRpcResponse {
    pub fn ok(result: Value) -> Self {
        Self {
            ok: true,
            result,
            error: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            result: Value::Null,
            error: Some(msg.into()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlStreamStart {
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    /// Preferred codec: `"h264"` (default) or `"jpeg"`.
    #[serde(default = "default_stream_codec")]
    pub codec: String,
    #[serde(default = "default_stream_fps")]
    pub fps: u32,
    #[serde(default = "default_stream_bitrate")]
    pub bitrate_bps: u32,
    #[serde(default = "default_max_edge")]
    pub max_edge: u32,
    #[serde(default = "default_quality")]
    pub quality: u8,
    /// Optional viewer display width to match on desktop hosts (auto-restored on disconnect).
    #[serde(default)]
    pub target_width: Option<u16>,
    /// Optional viewer display height to match on desktop hosts (auto-restored on disconnect).
    #[serde(default)]
    pub target_height: Option<u16>,
    /// Optional viewer DPI scale percentage (100..=300) applied when resolution matches.
    #[serde(default)]
    pub target_scale_percent: Option<u16>,
    /// Whether live remote audio loopback streaming should start enabled.
    #[serde(default)]
    pub audio: bool,
    /// When true on desktop hosts, omit the host cursor from captured video frames and stream
    /// lightweight `cursor` shape change events so the viewer renders a 0ms single local cursor.
    #[serde(default)]
    pub hide_cursor: bool,
    /// When true, the receiver periodically sends lightweight `{"type":"ack","pts_us":...}`
    /// acknowledgements so the host bounds in-flight video frames to prevent QUIC bufferbloat.
    #[serde(default)]
    pub pacing_ack: bool,
    /// When true, desktop hosts asynchronously send a bit-exact lossless RGB 4:4:4 PNG overlay
    /// (`FRAME_VIDEO_REFINE` / `0x04`) shortly after screen motion settles.
    #[serde(default)]
    pub lossless_refine: bool,
}

fn default_stream_codec() -> String {
    "h264".to_owned()
}
fn default_stream_fps() -> u32 {
    30
}
fn default_stream_bitrate() -> u32 {
    6_000_000
}
fn default_max_edge() -> u32 {
    1600
}
fn default_quality() -> u8 {
    78
}

impl Default for ControlStreamStart {
    fn default() -> Self {
        Self {
            display: None,
            display_id: None,
            codec: default_stream_codec(),
            fps: default_stream_fps(),
            bitrate_bps: default_stream_bitrate(),
            max_edge: default_max_edge(),
            quality: default_quality(),
            target_width: None,
            target_height: None,
            target_scale_percent: None,
            audio: false,
            hide_cursor: false,
            pacing_ack: false,
            lossless_refine: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlStreamMeta {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub display_id: Option<i32>,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub control_state: Value,
    #[serde(default)]
    pub displays: Value,
    /// True when the host omits its cursor from captured frames and emits `cursor` shape events.
    #[serde(default)]
    pub cursor_hidden: bool,
}

#[derive(Clone, Debug)]
pub struct H264VideoFrame {
    pub keyframe: bool,
    pub keepalive: bool,
    pub width: u16,
    pub height: u16,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

impl H264VideoFrame {
    fn append_ws_packet(&self, out: &mut Vec<u8>) {
        out.push(WS_BIN_H264_MAGIC);
        let mut flags = 0u8;
        if self.keyframe {
            flags |= VIDEO_FLAG_KEYFRAME;
        }
        if self.keepalive {
            flags |= VIDEO_FLAG_KEEPALIVE;
        }
        out.push(flags);
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.pts_us.to_be_bytes());
        out.extend_from_slice(&self.data);
    }

    /// Encodes into the unified binary packet shared between QUIC `FRAME_VIDEO_H264` and
    /// WebSocket WebCodecs viewers (`[0x02][flags][width:u16][height:u16][pts_us:u64][annex_b]`).
    pub fn encode_ws_packet(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(H264_HEADER_BYTES + self.data.len());
        self.append_ws_packet(&mut out);
        out
    }

    /// Encodes a complete length-prefixed `/astmora/control/1` wire frame in a single allocation
    /// (`[FRAME_VIDEO_H264][payload_len: u32 BE][0x02...ws_packet...]`), avoiding double copy.
    pub fn encode_control_frame(&self) -> Result<Vec<u8>, ControlProtoError> {
        let payload_len = H264_HEADER_BYTES + self.data.len();
        if payload_len > MAX_CONTROL_FRAME_BYTES {
            return Err(ControlProtoError::FrameTooLarge(payload_len));
        }
        let mut out = Vec::with_capacity(5 + payload_len);
        out.push(FRAME_VIDEO_H264);
        out.extend_from_slice(&(payload_len as u32).to_be_bytes());
        self.append_ws_packet(&mut out);
        Ok(out)
    }

    pub fn decode_ws_packet(buf: &[u8]) -> Result<Self, ControlProtoError> {
        if buf.len() < H264_HEADER_BYTES || buf[0] != WS_BIN_H264_MAGIC {
            return Err(ControlProtoError::InvalidHeader);
        }
        let keyframe = (buf[1] & VIDEO_FLAG_KEYFRAME) != 0;
        let keepalive = (buf[1] & VIDEO_FLAG_KEEPALIVE) != 0;
        let width = u16::from_be_bytes([buf[2], buf[3]]);
        let height = u16::from_be_bytes([buf[4], buf[5]]);
        let pts_us = u64::from_be_bytes([
            buf[6], buf[7], buf[8], buf[9], buf[10], buf[11], buf[12], buf[13],
        ]);
        Ok(Self {
            keyframe,
            keepalive,
            width,
            height,
            pts_us,
            data: buf[H264_HEADER_BYTES..].to_vec(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct LosslessRefineFrame {
    pub flags: u8,
    pub width: u16,
    pub height: u16,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

impl LosslessRefineFrame {
    /// Builds a rectangular tiled RGB 4:4:4 lossless PNG patch frame (`REFINE_FLAG_TILE_PATCH`).
    pub fn tile_patch(
        frame_w: u16,
        frame_h: u16,
        seq: u64,
        x: u16,
        y: u16,
        rw: u16,
        rh: u16,
        png_bytes: &[u8],
    ) -> Self {
        let mut data = Vec::with_capacity(REFINE_TILE_RECT_BYTES + png_bytes.len());
        data.extend_from_slice(&x.to_be_bytes());
        data.extend_from_slice(&y.to_be_bytes());
        data.extend_from_slice(&rw.to_be_bytes());
        data.extend_from_slice(&rh.to_be_bytes());
        data.extend_from_slice(png_bytes);
        Self {
            flags: REFINE_FLAG_TILE_PATCH,
            width: frame_w,
            height: frame_h,
            pts_us: seq,
            data,
        }
    }

    fn append_ws_packet(&self, out: &mut Vec<u8>) {
        out.push(WS_BIN_REFINE_MAGIC);
        out.push(self.flags);
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.pts_us.to_be_bytes());
        out.extend_from_slice(&self.data);
    }

    pub fn encode_ws_packet(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(REFINE_HEADER_BYTES + self.data.len());
        self.append_ws_packet(&mut out);
        out
    }

    pub fn encode_control_frame(&self) -> Result<Vec<u8>, ControlProtoError> {
        let payload_len = REFINE_HEADER_BYTES + self.data.len();
        if payload_len > MAX_CONTROL_FRAME_BYTES {
            return Err(ControlProtoError::FrameTooLarge(payload_len));
        }
        let mut out = Vec::with_capacity(5 + payload_len);
        out.push(FRAME_VIDEO_REFINE);
        out.extend_from_slice(&(payload_len as u32).to_be_bytes());
        self.append_ws_packet(&mut out);
        Ok(out)
    }

    pub fn decode_ws_packet(buf: &[u8]) -> Result<Self, ControlProtoError> {
        if buf.len() < REFINE_HEADER_BYTES || buf[0] != WS_BIN_REFINE_MAGIC {
            return Err(ControlProtoError::InvalidHeader);
        }
        let flags = buf[1];
        let width = u16::from_be_bytes([buf[2], buf[3]]);
        let height = u16::from_be_bytes([buf[4], buf[5]]);
        let pts_us = u64::from_be_bytes([
            buf[6], buf[7], buf[8], buf[9], buf[10], buf[11], buf[12], buf[13],
        ]);
        Ok(Self {
            flags,
            width,
            height,
            pts_us,
            data: buf[REFINE_HEADER_BYTES..].to_vec(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct AudioPcmFrame {
    pub codec: u8,
    pub channels: u8,
    pub sample_rate: u32,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

impl AudioPcmFrame {
    fn append_ws_packet(&self, out: &mut Vec<u8>) {
        out.push(WS_BIN_AUDIO_MAGIC);
        out.push(self.codec);
        out.push(self.channels);
        out.push(0);
        out.extend_from_slice(&self.sample_rate.to_be_bytes());
        out.extend_from_slice(&self.pts_us.to_be_bytes());
        out.extend_from_slice(&self.data);
    }

    pub fn encode_ws_packet(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(AUDIO_HEADER_BYTES + self.data.len());
        self.append_ws_packet(&mut out);
        out
    }

    /// Encodes a complete length-prefixed `/astmora/control/1` wire frame in a single allocation
    /// (`[FRAME_AUDIO_PCM][payload_len: u32 BE][0x03...ws_packet...]`), avoiding double copy.
    pub fn encode_control_frame(&self) -> Result<Vec<u8>, ControlProtoError> {
        let payload_len = AUDIO_HEADER_BYTES + self.data.len();
        if payload_len > MAX_CONTROL_FRAME_BYTES {
            return Err(ControlProtoError::FrameTooLarge(payload_len));
        }
        let mut out = Vec::with_capacity(5 + payload_len);
        out.push(FRAME_AUDIO_PCM);
        out.extend_from_slice(&(payload_len as u32).to_be_bytes());
        self.append_ws_packet(&mut out);
        Ok(out)
    }

    pub fn decode_ws_packet(buf: &[u8]) -> Result<Self, ControlProtoError> {
        if buf.len() < AUDIO_HEADER_BYTES || buf[0] != WS_BIN_AUDIO_MAGIC {
            return Err(ControlProtoError::InvalidHeader);
        }
        let codec = buf[1];
        let channels = buf[2].clamp(1, 2);
        let sample_rate = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let pts_us = u64::from_be_bytes([
            buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
        ]);
        Ok(Self {
            codec,
            channels,
            sample_rate,
            pts_us,
            data: buf[AUDIO_HEADER_BYTES..].to_vec(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct ImageFallbackFrame {
    pub is_png: bool,
    pub width: u16,
    pub height: u16,
    pub data: Vec<u8>,
}

impl ImageFallbackFrame {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(5 + self.data.len());
        out.push(if self.is_png { 1 } else { 0 });
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ControlProtoError> {
        if buf.len() < 5 {
            return Err(ControlProtoError::InvalidHeader);
        }
        let is_png = buf[0] == 1;
        let width = u16::from_be_bytes([buf[1], buf[2]]);
        let height = u16::from_be_bytes([buf[3], buf[4]]);
        Ok(Self {
            is_png,
            width,
            height,
            data: buf[5..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h264_ws_packet_roundtrip_and_distinct_from_jpeg_png() {
        let frame = H264VideoFrame {
            keyframe: true,
            keepalive: false,
            width: 1920,
            height: 1080,
            pts_us: 123_456_789,
            data: vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1f],
        };
        let encoded = frame.encode_ws_packet();
        assert_eq!(encoded[0], WS_BIN_H264_MAGIC);
        assert_ne!(encoded[0], 0xFF); // JPEG SOI
        assert_ne!(encoded[0], 0x89); // PNG magic

        let decoded = H264VideoFrame::decode_ws_packet(&encoded).unwrap();
        assert!(decoded.keyframe);
        assert_eq!(decoded.width, 1920);
        assert_eq!(decoded.height, 1080);
        assert_eq!(decoded.pts_us, 123_456_789);
        assert_eq!(decoded.data, frame.data);
    }

    #[test]
    fn image_fallback_roundtrip() {
        let img = ImageFallbackFrame {
            is_png: false,
            width: 1280,
            height: 720,
            data: vec![0xFF, 0xD8, 0xFF, 0xE0],
        };
        let raw = img.encode();
        let decoded = ImageFallbackFrame::decode(&raw).unwrap();
        assert!(!decoded.is_png);
        assert_eq!(decoded.width, 1280);
        assert_eq!(decoded.height, 720);
        assert_eq!(decoded.data, img.data);
    }

    #[test]
    fn audio_pcm_ws_packet_roundtrip() {
        let frame = AudioPcmFrame {
            codec: AUDIO_CODEC_PCM16LE,
            channels: 2,
            sample_rate: 24_000,
            pts_us: 9_876_543,
            data: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        let encoded = frame.encode_ws_packet();
        assert_eq!(encoded[0], WS_BIN_AUDIO_MAGIC);
        let decoded = AudioPcmFrame::decode_ws_packet(&encoded).unwrap();
        assert_eq!(decoded.codec, AUDIO_CODEC_PCM16LE);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.sample_rate, 24_000);
        assert_eq!(decoded.pts_us, 9_876_543);
        assert_eq!(decoded.data, frame.data);

        let wire = frame.encode_control_frame().unwrap();
        assert_eq!(wire[0], FRAME_AUDIO_PCM);
        let len = u32::from_be_bytes([wire[1], wire[2], wire[3], wire[4]]) as usize;
        assert_eq!(len, encoded.len());
        assert_eq!(&wire[5..], encoded.as_slice());
    }

    #[test]
    fn h264_control_frame_single_alloc_matches_framed_ws_packet() {
        let frame = H264VideoFrame {
            keyframe: false,
            keepalive: true,
            width: 1280,
            height: 720,
            pts_us: 42_000,
            data: vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a],
        };
        let ws = frame.encode_ws_packet();
        assert_eq!(ws[1] & VIDEO_FLAG_KEEPALIVE, VIDEO_FLAG_KEEPALIVE);
        assert!(H264VideoFrame::decode_ws_packet(&ws).unwrap().keepalive);
        let wire = frame.encode_control_frame().unwrap();
        assert_eq!(wire[0], FRAME_VIDEO_H264);
        let len = u32::from_be_bytes([wire[1], wire[2], wire[3], wire[4]]) as usize;
        assert_eq!(len, ws.len());
        assert_eq!(&wire[5..], ws.as_slice());

        let refine = LosslessRefineFrame {
            flags: REFINE_FLAG_FULL_PNG,
            width: 1920,
            height: 1080,
            pts_us: 77_000,
            data: vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
        };
        let rws = refine.encode_ws_packet();
        assert_eq!(rws[0], WS_BIN_REFINE_MAGIC);
        let rdec = LosslessRefineFrame::decode_ws_packet(&rws).unwrap();
        assert_eq!(rdec.flags, REFINE_FLAG_FULL_PNG);
        assert_eq!(rdec.width, 1920);
        assert_eq!(rdec.height, 1080);
        assert_eq!(rdec.pts_us, 77_000);
        assert_eq!(rdec.data, refine.data);
        let rwire = refine.encode_control_frame().unwrap();
        assert_eq!(rwire[0], FRAME_VIDEO_REFINE);

        let tile = LosslessRefineFrame::tile_patch(
            1920,
            1080,
            42,
            320,
            240,
            480,
            360,
            &[0x89, 0x50, 0x4E, 0x47],
        );
        let tws = tile.encode_ws_packet();
        let tdec = LosslessRefineFrame::decode_ws_packet(&tws).unwrap();
        assert_eq!(tdec.flags, REFINE_FLAG_TILE_PATCH);
        assert_eq!(tdec.pts_us, 42);
        assert_eq!(u16::from_be_bytes([tdec.data[0], tdec.data[1]]), 320);
        assert_eq!(u16::from_be_bytes([tdec.data[2], tdec.data[3]]), 240);
        assert_eq!(u16::from_be_bytes([tdec.data[4], tdec.data[5]]), 480);
        assert_eq!(u16::from_be_bytes([tdec.data[6], tdec.data[7]]), 360);
        assert_eq!(&tdec.data[8..], &[0x89, 0x50, 0x4E, 0x47]);

        let old_json = br#"{"fps":60,"hide_cursor":true}"#;
        let parsed: ControlStreamStart = serde_json::from_slice(old_json).unwrap();
        assert!(!parsed.pacing_ack);
        assert!(!parsed.lossless_refine);
        assert!(parsed.hide_cursor);
    }
}
