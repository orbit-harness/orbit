//! Phase 2 binary multiplexed frame format and incremental streaming decoder (RFC 0004 §3.3).
//!
//! Wire layout (big-endian, fixed 9-byte header):
//! - bytes 0..4: `channel_id: u32` (`0` = Control Channel, `>= 1` = Attached Session Channel)
//! - byte  4:    `kind: u8` (`0x01`..=`0x0A`)
//! - bytes 5..9: `payload_len: u32` (hard limit `MAX_FRAME_PAYLOAD = 4_194_304` = 4 MiB)
//! - bytes 9..:  `payload` (`payload_len` bytes)

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ProtocolError;

pub const FRAME_HEADER_LEN: usize = 9;
pub const MAX_FRAME_PAYLOAD: usize = 4_194_304;
pub const DEFAULT_ATTACH_CREDIT_BYTES: u32 = 262_144;
pub const INITIAL_REPAINT_BURST_CAP_BYTES: u32 = 4_194_304;
pub const DEFAULT_QUIET_WINDOW_MS: u64 = 2_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum FrameKind {
    ControlJson = 0x01,
    DataOut = 0x02,
    DataIn = 0x03,
    AutomaticInput = 0x04,
    Credit = 0x05,
    Resize = 0x06,
    Focus = 0x07,
    Facts = 0x08,
    SizeControl = 0x09,
    Close = 0x0A,
    /// Ordered resync barrier sent immediately before a fresh `DATA_OUT` VT snapshot.
    Resync = 0x0B,
}

impl FrameKind {
    pub fn from_u8(raw: u8) -> Result<Self, ProtocolError> {
        match raw {
            0x01 => Ok(Self::ControlJson),
            0x02 => Ok(Self::DataOut),
            0x03 => Ok(Self::DataIn),
            0x04 => Ok(Self::AutomaticInput),
            0x05 => Ok(Self::Credit),
            0x06 => Ok(Self::Resize),
            0x07 => Ok(Self::Focus),
            0x08 => Ok(Self::Facts),
            0x09 => Ok(Self::SizeControl),
            0x0A => Ok(Self::Close),
            0x0B => Ok(Self::Resync),
            other => Err(ProtocolError::UnknownFrameKind(other)),
        }
    }

    pub fn as_u8(self) -> u8 {
        self as u8
    }

    /// Enforce channel allocation rules (RFC 0004 §3.3):
    /// - `CONTROL_JSON` (`0x01`) is valid ONLY on `channel_id == 0`.
    /// - Session frames (`0x02`..=`0x0A`) are valid ONLY on `channel_id >= 1`.
    pub fn validate_channel(self, channel_id: u32) -> Result<(), ProtocolError> {
        match self {
            Self::ControlJson if channel_id == 0 => Ok(()),
            Self::ControlJson => Err(ProtocolError::InvalidChannel {
                kind: self.as_u8(),
                channel_id,
            }),
            _ if channel_id >= 1 => Ok(()),
            _ => Err(ProtocolError::InvalidChannel {
                kind: self.as_u8(),
                channel_id,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub channel_id: u32,
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(channel_id: u32, kind: FrameKind, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        kind.validate_channel(channel_id)?;
        if payload.len() > MAX_FRAME_PAYLOAD {
            return Err(ProtocolError::FrameTooLarge {
                len: payload.len(),
                max: MAX_FRAME_PAYLOAD,
            });
        }
        Ok(Self {
            channel_id,
            kind,
            payload,
        })
    }

    pub fn control_json<T: Serialize>(value: &T) -> Result<Self, ProtocolError> {
        let payload = serde_json::to_vec(value)?;
        Self::new(0, FrameKind::ControlJson, payload)
    }

    pub fn data_out(channel_id: u32, bytes: Vec<u8>) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::DataOut, bytes)
    }

    pub fn data_in(channel_id: u32, bytes: Vec<u8>) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::DataIn, bytes)
    }

    pub fn automatic_input(
        channel_id: u32,
        input: &AutomaticInputPayload,
    ) -> Result<Self, ProtocolError> {
        Self::new(
            channel_id,
            FrameKind::AutomaticInput,
            serde_json::to_vec(input)?,
        )
    }

    pub fn credit(channel_id: u32, bytes: u32) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::Credit, bytes.to_be_bytes().to_vec())
    }

    pub fn resize(channel_id: u32, resize: ResizePayload) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::Resize, resize.encode().to_vec())
    }

    pub fn focus(channel_id: u32, focused: bool) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::Focus, vec![u8::from(focused)])
    }

    pub fn facts(channel_id: u32, facts: &SessionFacts) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::Facts, serde_json::to_vec(facts)?)
    }

    pub fn size_control(channel_id: u32, ctrl: &SizeControlPayload) -> Result<Self, ProtocolError> {
        Self::new(
            channel_id,
            FrameKind::SizeControl,
            serde_json::to_vec(ctrl)?,
        )
    }

    pub fn close(channel_id: u32, close: &ClosePayload) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::Close, serde_json::to_vec(close)?)
    }

    pub fn resync(channel_id: u32, resync: &ResyncPayload) -> Result<Self, ProtocolError> {
        Self::new(channel_id, FrameKind::Resync, serde_json::to_vec(resync)?)
    }

    /// Encode this frame into big-endian wire bytes (9-byte header + payload).
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        self.kind.validate_channel(self.channel_id)?;
        if self.payload.len() > MAX_FRAME_PAYLOAD {
            return Err(ProtocolError::FrameTooLarge {
                len: self.payload.len(),
                max: MAX_FRAME_PAYLOAD,
            });
        }
        let len_u32 =
            u32::try_from(self.payload.len()).map_err(|_| ProtocolError::FrameTooLarge {
                len: self.payload.len(),
                max: MAX_FRAME_PAYLOAD,
            })?;
        let mut out = Vec::with_capacity(FRAME_HEADER_LEN + self.payload.len());
        out.extend_from_slice(&self.channel_id.to_be_bytes());
        out.push(self.kind.as_u8());
        out.extend_from_slice(&len_u32.to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    /// Decode a complete buffer containing exactly one binary frame.
    ///
    /// Validates the 9-byte header directly on `&[u8]` before allocating `payload`.
    pub fn decode_exact(buf: &[u8]) -> Result<Self, ProtocolError> {
        if buf.len() < FRAME_HEADER_LEN {
            return Err(ProtocolError::InvalidFrameHeader(
                "truncated binary frame".to_string(),
            ));
        }
        let channel_id = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let kind = FrameKind::from_u8(buf[4])?;
        kind.validate_channel(channel_id)?;
        let payload_len = u32::from_be_bytes([buf[5], buf[6], buf[7], buf[8]]) as usize;
        if payload_len > MAX_FRAME_PAYLOAD {
            return Err(ProtocolError::FrameTooLarge {
                len: payload_len,
                max: MAX_FRAME_PAYLOAD,
            });
        }
        let total = FRAME_HEADER_LEN + payload_len;
        if buf.len() < total {
            return Err(ProtocolError::InvalidFrameHeader(
                "truncated binary frame".to_string(),
            ));
        }
        if buf.len() > total {
            return Err(ProtocolError::InvalidFrameHeader(format!(
                "unexpected {} trailing byte(s) after frame",
                buf.len() - total
            )));
        }
        Ok(Self {
            channel_id,
            kind,
            payload: buf[FRAME_HEADER_LEN..total].to_vec(),
        })
    }

    pub fn decode_credit(&self) -> Result<u32, ProtocolError> {
        if self.kind != FrameKind::Credit {
            return Err(ProtocolError::InvalidPayload(format!(
                "expected Credit frame, got {:?}",
                self.kind
            )));
        }
        let arr: [u8; 4] = self.payload.as_slice().try_into().map_err(|_| {
            ProtocolError::InvalidPayload(format!(
                "CREDIT payload must be 4 bytes, got {}",
                self.payload.len()
            ))
        })?;
        Ok(u32::from_be_bytes(arr))
    }

    pub fn decode_resize(&self) -> Result<ResizePayload, ProtocolError> {
        if self.kind != FrameKind::Resize {
            return Err(ProtocolError::InvalidPayload(format!(
                "expected Resize frame, got {:?}",
                self.kind
            )));
        }
        ResizePayload::decode(&self.payload)
    }

    pub fn decode_focus(&self) -> Result<bool, ProtocolError> {
        if self.kind != FrameKind::Focus {
            return Err(ProtocolError::InvalidPayload(format!(
                "expected Focus frame, got {:?}",
                self.kind
            )));
        }
        match self.payload.as_slice() {
            [0] => Ok(false),
            [1] => Ok(true),
            other => Err(ProtocolError::InvalidPayload(format!(
                "FOCUS payload must be [0] or [1], got {other:?}"
            ))),
        }
    }

    pub fn decode_json<T: for<'de> Deserialize<'de>>(&self) -> Result<T, ProtocolError> {
        Ok(serde_json::from_slice(&self.payload)?)
    }
}

/// Maximum buffered bytes accepted by `FrameDecoder::try_push` (one max frame + header).
pub const MAX_DECODER_BUFFER_BYTES: usize = FRAME_HEADER_LEN + MAX_FRAME_PAYLOAD;
const DECODER_SHRINK_THRESHOLD_BYTES: usize = 64 * 1024;

/// Incremental, allocation-safe binary frame decoder supporting arbitrarily fragmented
/// socket/pipe/TCP reads. Fails closed on header inspection before buffering oversized frames.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Bounded push for untrusted socket/pipe readers: rejects chunks that would exceed
    /// `MAX_DECODER_BUFFER_BYTES` without growing the internal buffer unboundedly.
    pub fn try_push(&mut self, bytes: &[u8]) -> Result<(), ProtocolError> {
        let next_len = self.buf.len().saturating_add(bytes.len());
        if next_len > MAX_DECODER_BUFFER_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len: next_len,
                max: MAX_DECODER_BUFFER_BYTES,
            });
        }
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProtocolError> {
        if self.buf.len() < FRAME_HEADER_LEN {
            return Ok(None);
        }
        let channel_id = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]);
        let kind = FrameKind::from_u8(self.buf[4])?;
        kind.validate_channel(channel_id)?;
        let payload_len =
            u32::from_be_bytes([self.buf[5], self.buf[6], self.buf[7], self.buf[8]]) as usize;
        if payload_len > MAX_FRAME_PAYLOAD {
            return Err(ProtocolError::FrameTooLarge {
                len: payload_len,
                max: MAX_FRAME_PAYLOAD,
            });
        }
        let total = FRAME_HEADER_LEN + payload_len;
        if self.buf.len() < total {
            return Ok(None);
        }
        let payload = self.buf[FRAME_HEADER_LEN..total].to_vec();
        self.buf.drain(..total);
        if self.buf.is_empty() && self.buf.capacity() > DECODER_SHRINK_THRESHOLD_BYTES {
            self.buf.shrink_to(DECODER_SHRINK_THRESHOLD_BYTES);
        }
        Ok(Some(Frame {
            channel_id,
            kind,
            payload,
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResizePayload {
    pub cols: u16,
    pub rows: u16,
    pub pixel_w: u16,
    pub pixel_h: u16,
}

impl ResizePayload {
    pub fn encode(self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0..2].copy_from_slice(&self.cols.to_be_bytes());
        out[2..4].copy_from_slice(&self.rows.to_be_bytes());
        out[4..6].copy_from_slice(&self.pixel_w.to_be_bytes());
        out[6..8].copy_from_slice(&self.pixel_h.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() != 8 {
            return Err(ProtocolError::InvalidPayload(format!(
                "RESIZE payload must be 8 bytes, got {}",
                bytes.len()
            )));
        }
        Ok(Self {
            cols: u16::from_be_bytes([bytes[0], bytes[1]]),
            rows: u16::from_be_bytes([bytes[2], bytes[3]]),
            pixel_w: u16::from_be_bytes([bytes[4], bytes[5]]),
            pixel_h: u16::from_be_bytes([bytes[6], bytes[7]]),
        })
    }
}

fn default_true() -> bool {
    true
}

fn default_quiet_window_ms() -> u64 {
    DEFAULT_QUIET_WINDOW_MS
}

/// Wire-level terminal input/output mode snapshot (decoupled from `orbit-vt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTermModes {
    #[serde(default)]
    pub alt_screen: bool,
    #[serde(default)]
    pub application_cursor: bool,
    #[serde(default)]
    pub application_keypad: bool,
    #[serde(default)]
    pub bracketed_paste: bool,
    #[serde(default)]
    pub focus_events: bool,
    #[serde(default)]
    pub mouse_report_click: bool,
    #[serde(default)]
    pub mouse_drag: bool,
    #[serde(default)]
    pub mouse_motion: bool,
    #[serde(default)]
    pub sgr_mouse: bool,
    #[serde(default)]
    pub kitty_keyboard_flags: u8,
    #[serde(default)]
    pub synchronized_output: bool,
    #[serde(default = "default_true")]
    pub show_cursor: bool,
}

impl Default for WireTermModes {
    fn default() -> Self {
        Self {
            alt_screen: false,
            application_cursor: false,
            application_keypad: false,
            bracketed_paste: false,
            focus_events: false,
            mouse_report_click: false,
            mouse_drag: false,
            mouse_motion: false,
            sgr_mouse: false,
            kitty_keyboard_flags: 0,
            synchronized_output: false,
            show_cursor: true,
        }
    }
}

/// Ordered `RESYNC` (`0x0B`) barrier payload emitted right before a fresh `DATA_OUT` snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResyncPayload {
    pub history_end_line: u64,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub modes: WireTermModes,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub snapshot_bytes: usize,
}

/// Authoritative external seat runtime state supplied by `orbitd` on `session.inject_wake`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalSeatStatus {
    Idle,
    Working,
    Blocked,
    Crashed,
    Stalled,
}

/// Terminal recorded outcome for an `op_id` inside `termd`'s bounded dedup table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpOutcome {
    Written,
    Aborted,
    Uncertain,
    CanceledBeforeWrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomaticInputPayload {
    pub ticket_id: String,
    pub op_id: String,
    pub text: String,
    #[serde(default = "default_true")]
    pub submit_cr: bool,
    #[serde(default = "default_true")]
    pub require_idle: bool,
    #[serde(default = "default_true")]
    pub require_empty_draft: bool,
    #[serde(default = "default_quiet_window_ms")]
    pub quiet_window_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_status: Option<ExternalSeatStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeControlAction {
    Grant,
    Revoke,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeControlPayload {
    pub action: SizeControlAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_client_id: Option<String>,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosePayload {
    pub code: String,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TermLiveness {
    #[default]
    Live,
    Exited,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Osc7501StatusRecord {
    pub id: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFacts {
    pub term_id: String,
    #[serde(default)]
    pub liveness: TermLiveness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub osc_7501_records: BTreeMap<String, Osc7501StatusRecord>,
    #[serde(default)]
    pub draft_non_empty: bool,
    #[serde(default)]
    pub draft_wait: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Value>,
}

impl SessionFacts {
    pub fn has_busy_osc7501(&self) -> bool {
        self.osc_7501_records.values().any(|rec| {
            matches!(
                rec.state.trim().to_ascii_lowercase().as_str(),
                "working" | "blocked"
            )
        })
    }
}
