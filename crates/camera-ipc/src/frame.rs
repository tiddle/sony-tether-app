//! The framing on the pipe: a length, a kind, and a payload.
//!
//! A frame is a 4-byte little-endian length, one kind byte, then the payload. The length
//! counts the kind byte and the payload, so a reader knows exactly how much to take.

use std::io::{self, Read, Write};

/// The largest frame either side will send or accept.
///
/// A corrupt or hostile length must not make the other side allocate a gigabyte before it
/// notices. A post-view JPEG is the largest thing that crosses the pipe, and this is far
/// above one.
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// What a frame carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    Event,
}

impl Kind {
    pub fn as_u8(self) -> u8 {
        match self {
            Kind::Command => 1,
            Kind::Event => 2,
        }
    }

    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Kind::Command),
            2 => Some(Kind::Event),
            _ => None,
        }
    }
}

/// Write one frame and flush it, so the other side is not waiting on a buffer.
pub fn write_frame(writer: &mut impl Write, kind: Kind, payload: &[u8]) -> io::Result<()> {
    let len = payload.len() + 1;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame of {len} bytes is larger than the {MAX_FRAME}-byte limit"),
        ));
    }

    writer.write_all(&(len as u32).to_le_bytes())?;
    writer.write_all(&[kind.as_u8()])?;
    writer.write_all(payload)?;
    writer.flush()
}

/// Read one frame.
///
/// `Ok(None)` is a clean end of stream **at a frame boundary**: the helper exited and said
/// nothing, which the parent reports as the helper stopping. A stream that ends part-way
/// through a frame is an error, because it is a broken pipe rather than an exit.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<(Kind, Vec<u8>)>> {
    let mut header = [0u8; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;

    let len = u32::from_le_bytes(header) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} is out of range"),
        ));
    }

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;

    let kind = Kind::from_u8(body[0]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown frame kind {}", body[0]),
        )
    })?;
    Ok(Some((kind, body[1..].to_vec())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn round_trip(kind: Kind, payload: &[u8]) -> (Kind, Vec<u8>) {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, kind, payload).unwrap();
        read_frame(&mut Cursor::new(buffer)).unwrap().unwrap()
    }

    #[test]
    fn a_frame_survives_the_pipe() {
        let (kind, payload) = round_trip(Kind::Command, b"{\"hello\":1}");
        assert_eq!(kind, Kind::Command);
        assert_eq!(payload, b"{\"hello\":1}");

        let (kind, payload) = round_trip(Kind::Event, &[]);
        assert_eq!(kind, Kind::Event);
        assert!(payload.is_empty(), "an empty payload is still a frame");
    }

    #[test]
    fn a_clean_end_of_stream_is_not_an_error() {
        // Nothing to read: the helper exited between frames.
        assert_eq!(read_frame(&mut Cursor::new(Vec::new())).unwrap(), None);
    }

    #[test]
    fn a_stream_that_ends_mid_frame_is_an_error() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, Kind::Event, b"a longer payload").unwrap();
        buffer.truncate(buffer.len() - 4);

        let err = read_frame(&mut Cursor::new(buffer)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_length_out_of_range_is_refused() {
        // Zero, and a length far above the cap. Neither may be allocated.
        for len in [0u32, (MAX_FRAME as u32) + 1, u32::MAX] {
            let bytes = len.to_le_bytes();
            let err = read_frame(&mut Cursor::new(bytes.to_vec())).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "length {len}");
        }
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&2u32.to_le_bytes()); // length 2: kind + 1 payload byte
        buffer.push(9); // not a known kind
        buffer.push(0);
        let err = read_frame(&mut Cursor::new(buffer)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_frame_larger_than_the_limit_is_not_written() {
        let payload = vec![0u8; MAX_FRAME];
        let err = write_frame(&mut Vec::new(), Kind::Event, &payload).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
