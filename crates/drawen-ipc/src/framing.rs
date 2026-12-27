//! Length-prefixed bounded framing and payload codecs.

use std::io::{Read, Write};

use crate::error::IpcError;

/// Default maximum frame payload size (4 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Configuration for length-prefixed framing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameConfig {
    /// Maximum allowed payload size in bytes for both reading and writing.
    pub max_frame_bytes: usize,
}

impl Default for FrameConfig {
    fn default() -> Self {
        Self {
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }
}

impl FrameConfig {
    /// Creates a frame configuration with the given maximum payload size.
    #[must_use]
    pub const fn new(max_frame_bytes: usize) -> Self {
        Self { max_frame_bytes }
    }

    /// Returns a copy with an updated maximum payload size.
    #[must_use]
    pub const fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }
}

/// Writes one big-endian `u32` length-prefixed frame to `writer`.
///
/// # Errors
///
/// Returns [`IpcError::FrameTooLarge`] if `payload.len()` exceeds
/// `config.max_frame_bytes` or `u32::MAX`, or [`IpcError::Io`] /
/// [`IpcError::ConnectionClosed`] on write failure.
pub fn write_frame(
    writer: &mut impl Write,
    payload: &[u8],
    config: FrameConfig,
) -> Result<(), IpcError> {
    if payload.len() > config.max_frame_bytes {
        return Err(IpcError::FrameTooLarge {
            size: payload.len(),
            max: config.max_frame_bytes,
        });
    }
    let len = u32::try_from(payload.len()).map_err(|_| IpcError::FrameTooLarge {
        size: payload.len(),
        max: config.max_frame_bytes,
    })?;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

/// Reads one big-endian `u32` length-prefixed frame from `reader`.
///
/// Rejects frames larger than `config.max_frame_bytes` *before* allocating the
/// payload buffer, preventing out-of-memory attacks from malformed headers.
///
/// # Errors
///
/// Returns [`IpcError::ConnectionClosed`] on EOF, [`IpcError::FrameTooLarge`]
/// if the declared length exceeds `config.max_frame_bytes`, or [`IpcError::Io`]
/// / [`IpcError::Timeout`] on read failure.
pub fn read_frame(reader: &mut impl Read, config: FrameConfig) -> Result<Vec<u8>, IpcError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header) as usize;
    if len > config.max_frame_bytes {
        return Err(IpcError::FrameTooLarge {
            size: len,
            max: config.max_frame_bytes,
        });
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

/// Encodes and decodes typed messages into frame payloads.
pub trait Codec<T> {
    /// Serializes `value` into frame bytes.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Codec`] if serialization fails.
    fn encode(&self, value: &T) -> Result<Vec<u8>, IpcError>;

    /// Deserializes `bytes` into a `T`.
    ///
    /// # Errors
    ///
    /// Returns [`IpcError::Codec`] if deserialization fails.
    fn decode(&self, bytes: &[u8]) -> Result<T, IpcError>;
}

/// Zero-overhead passthrough codec for raw byte vectors.
#[derive(Clone, Copy, Debug, Default)]
pub struct BytesCodec;

impl Codec<Vec<u8>> for BytesCodec {
    fn encode(&self, value: &Vec<u8>) -> Result<Vec<u8>, IpcError> {
        Ok(value.clone())
    }

    fn decode(&self, bytes: &[u8]) -> Result<Vec<u8>, IpcError> {
        Ok(bytes.to_vec())
    }
}

/// UTF-8 string codec with no external dependencies.
#[derive(Clone, Copy, Debug, Default)]
pub struct Utf8Codec;

impl Codec<String> for Utf8Codec {
    fn encode(&self, value: &String) -> Result<Vec<u8>, IpcError> {
        Ok(value.as_bytes().to_vec())
    }

    fn decode(&self, bytes: &[u8]) -> Result<String, IpcError> {
        String::from_utf8(bytes.to_vec()).map_err(|err| IpcError::Codec(err.to_string()))
    }
}

/// JSON codec backed by `serde` and `serde_json`.
#[cfg(feature = "json")]
#[derive(Clone, Copy, Debug, Default)]
pub struct JsonCodec;

#[cfg(feature = "json")]
impl<T> Codec<T> for JsonCodec
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    fn encode(&self, value: &T) -> Result<Vec<u8>, IpcError> {
        serde_json::to_vec(value).map_err(|err| IpcError::Codec(err.to_string()))
    }

    fn decode(&self, bytes: &[u8]) -> Result<T, IpcError> {
        serde_json::from_slice(bytes).map_err(|err| IpcError::Codec(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn round_trips_frames_and_rejects_oversized() {
        let cfg = FrameConfig::new(16);
        let mut wire = Vec::new();
        write_frame(&mut wire, b"hello drawen", cfg).expect("writes");
        let mut cursor = Cursor::new(wire);
        assert_eq!(
            read_frame(&mut cursor, cfg).expect("reads"),
            b"hello drawen"
        );

        let oversized = vec![0u8; 17];
        let err = write_frame(&mut Vec::new(), &oversized, cfg).unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge { size: 17, max: 16 }));

        // Malicious header declaring 100 MiB is rejected before allocation.
        let bad_header = (100u32 * 1024 * 1024).to_be_bytes();
        let mut bad_cursor = Cursor::new(bad_header);
        let err = read_frame(&mut bad_cursor, cfg).unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge { max: 16, .. }));
    }

    #[test]
    fn eof_maps_to_connection_closed() {
        let mut empty = Cursor::new(Vec::<u8>::new());
        let err = read_frame(&mut empty, FrameConfig::default()).unwrap_err();
        assert!(matches!(err, IpcError::ConnectionClosed));
    }
}
