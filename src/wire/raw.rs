//! Budget checks for retained raw field values before they are re-encoded.
//!
//! Unknown fields are preserved as their exact value bytes. They were valid
//! under the configuration that decoded them, but a client may be built with
//! smaller container or nesting budgets before the model is written back.
//! Re-emitting the bytes without checking would let a preserved value bypass
//! the active limits, so this module scans the complete value with the current
//! budgets. It only reads the already-owned bytes; it does not allocate,
//! parse into models, or validate field semantics.

use super::config::WireConfig;
use super::error::WireError;
use super::types::WireType;

/// Checks one retained value against the container and nesting budgets.
///
/// `base_depth` is the encoder's current struct/container nesting depth. The
/// scanner applies the same scope rules as the decoder, so a value that fits
/// when it is decoded also fits when it is written back with the same budgets.
pub(crate) fn check_preserved_value(
    ty: WireType,
    bytes: &[u8],
    config: WireConfig,
    base_depth: usize,
) -> Result<(), WireError> {
    let mut cursor = Cursor {
        bytes,
        offset: 0,
        config,
    };
    cursor.skip_value(ty, base_depth)?;
    if cursor.offset != bytes.len() {
        return Err(WireError::Internal {
            reason: "retained unknown field has trailing bytes",
        });
    }
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
    config: WireConfig,
}

impl Cursor<'_> {
    fn skip_value(&mut self, ty: WireType, depth: usize) -> Result<(), WireError> {
        match ty {
            WireType::Bool | WireType::Byte => {
                self.advance(1)?;
            }
            WireType::I16 => {
                self.advance(2)?;
            }
            WireType::I32 => {
                self.advance(4)?;
            }
            WireType::I64 | WireType::Double => {
                self.advance(8)?;
            }
            WireType::String => {
                let len = self.read_length("string")?;
                self.advance(len)?;
            }
            WireType::Struct => {
                let depth = self.enter(depth)?;
                while let Some(field_type) = self.read_wire_type()? {
                    self.advance(2)?;
                    self.skip_value(field_type, depth)?;
                }
            }
            WireType::Map => {
                let depth = self.enter(depth)?;
                let key_type = self.read_required_wire_type()?;
                let value_type = self.read_required_wire_type()?;
                let len = self.read_container_len("map")?;
                for _ in 0..len {
                    self.skip_value(key_type, depth)?;
                    self.skip_value(value_type, depth)?;
                }
            }
            WireType::Set | WireType::List => {
                let depth = self.enter(depth)?;
                let element_type = self.read_required_wire_type()?;
                let what = if ty == WireType::Set { "set" } else { "list" };
                let len = self.read_container_len(what)?;
                for _ in 0..len {
                    self.skip_value(element_type, depth)?;
                }
            }
        }
        Ok(())
    }

    fn enter(&self, depth: usize) -> Result<usize, WireError> {
        if depth >= self.config.max_depth {
            return Err(WireError::DepthLimitExceeded {
                limit: self.config.max_depth,
            });
        }
        Ok(depth + 1)
    }

    fn read_container_len(&mut self, what: &'static str) -> Result<usize, WireError> {
        let len = self.read_length(what)?;
        if len > self.config.max_container_len {
            return Err(WireError::ContainerLengthLimitExceeded {
                limit: self.config.max_container_len,
            });
        }
        Ok(len)
    }

    fn read_length(&mut self, what: &'static str) -> Result<usize, WireError> {
        let value = self.read_i32()?;
        if value < 0 {
            return Err(WireError::NegativeLength { what, value });
        }
        Ok(value as usize)
    }

    fn read_i32(&mut self) -> Result<i32, WireError> {
        let bytes = self.take(4)?;
        Ok(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_wire_type(&mut self) -> Result<Option<WireType>, WireError> {
        let value = self.take(1)?[0];
        if value == 0 {
            return Ok(None);
        }
        WireType::from_u8(value)
            .map(Some)
            .ok_or(WireError::InvalidWireType { value })
    }

    fn read_required_wire_type(&mut self) -> Result<WireType, WireError> {
        self.read_wire_type()?
            .ok_or(WireError::InvalidWireType { value: 0 })
    }

    fn advance(&mut self, len: usize) -> Result<(), WireError> {
        self.take(len).map(|_| ())
    }

    fn take(&mut self, len: usize) -> Result<&[u8], WireError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(WireError::UnexpectedEof)?;
        let bytes = self
            .bytes
            .get(self.offset..end)
            .ok_or(WireError::UnexpectedEof)?;
        self.offset = end;
        Ok(bytes)
    }
}
