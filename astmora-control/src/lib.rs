//! `astmora-control`: Cross-platform remote desktop & mobile device control +
//! hardware-accelerated H.264 Annex-B streaming SDK for Astmora.
//!
//! Designed to run natively over `astmora-mesh` (`/astmora/control/1`).

pub mod desktop;
pub mod desktop_audio;
pub mod isolated_win;
pub mod isolated_x11;
pub mod mobile_bridge;
pub mod proto;
pub mod stream_engine;
pub mod transport;
#[cfg(feature = "webrtc")]
pub mod webrtc_host;

pub use desktop::{
    active_virtual_display_rect, apply_desktop_gui_env, execute_local_action, host_platform,
    init_platform_desktop, local_device_info, maybe_run_display_watchdog_from_env,
    maybe_run_session0_broker, maybe_run_vdd_maintenance_from_env, move_pid_windows_to_display,
    register_local_action_extension, snapshot_window_ids, LocalActionExtension, LocalActionFuture,
};
pub use proto::{
    AudioPcmFrame, ControlDeviceInfo, ControlProtoError, ControlRpcRequest, ControlRpcResponse,
    ControlStreamMeta, ControlStreamStart, H264VideoFrame, ImageFallbackFrame, LosslessRefineFrame,
    AUDIO_CODEC_PCM16LE, AUDIO_HEADER_BYTES, FRAME_AUDIO_PCM, FRAME_CONTROL_AUTH,
    FRAME_IMAGE_FALLBACK, FRAME_RPC_REQ, FRAME_RPC_RESP, FRAME_STREAM_CMD, FRAME_STREAM_EVENT,
    FRAME_STREAM_META, FRAME_STREAM_START, FRAME_VIDEO_H264, FRAME_VIDEO_REFINE,
    H264_HEADER_BYTES, REFINE_FLAG_FULL_PNG, REFINE_FLAG_TILE_PATCH, REFINE_HEADER_BYTES,
    REFINE_TILE_RECT_BYTES, VIDEO_FLAG_KEEPALIVE, VIDEO_FLAG_KEYFRAME, WEBRTC_CHUNK_HEADER_BYTES,
    WEBRTC_CHUNK_MAGIC, WEBRTC_MAX_CHUNK_PAYLOAD, WS_BIN_AUDIO_MAGIC, WS_BIN_H264_MAGIC,
    WS_BIN_REFINE_MAGIC,
};
pub use stream_engine::{
    spawn_local_stream, video_queue_channel, ControlStreamCommand, ControlStreamPacket,
    LocalStreamController, LocalStreamHandle, VideoQueueRx, VideoQueueTx, VideoTrySendError,
};
pub use transport::{
    handle_control_stream, handle_control_stream_with_initial_frame, invoke_control_rpc,
    invoke_control_rpc_with_auth, open_remote_control_stream, open_remote_control_stream_with_auth,
    read_control_frame, recv_raw_stream_packet, recv_stream_packet, send_stream_command,
    write_control_frame, RawControlStreamPacket, RemoteControlStream,
};
