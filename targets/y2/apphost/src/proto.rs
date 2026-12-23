//! Host protocol, version 1: 8-byte messages, `u16 type, u16 a, i32 b`, little-endian.

/// Why a message could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtoError {
    /// The message was not exactly 8 bytes.
    WrongSize(usize),
    /// The type number is not known in this direction.
    UnknownType(u16),
    /// A flag field held a value other than 0 or 1.
    BadValue,
}

/// Messages the app sends to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromApp {
    /// Type 1. `a` = protocol version.
    Hello { version: u16 },
    /// Type 2. `a` = buffer 0 or 1 is ready.
    Frame { buffer: u16 },
}

/// Messages the host sends to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToApp {
    /// Type 101. `a` = 1.
    Welcome,
    /// Type 102. `a` = buffer the app may draw in again.
    Release { buffer: u16 },
    /// Type 103. `a` = 1 Select or 2 Back; `b` = 1 down, 0 up.
    Key { key: u16, down: bool },
    /// Type 104. `b` = clicks, clockwise positive.
    Wheel { clicks: i32 },
    /// Type 105. Save and exit.
    Close,
    /// Type 106. `b` = 1 or 0.
    Visible { visible: bool },
    /// Type 107. Stop your sound.
    Quiet,
}

fn pack(t: u16, a: u16, b: i32) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&t.to_le_bytes());
    out[2..4].copy_from_slice(&a.to_le_bytes());
    out[4..8].copy_from_slice(&b.to_le_bytes());
    out
}

/// Splits an 8-byte message into (type, a, b), refusing any other size.
fn unpack(bytes: &[u8]) -> Result<(u16, u16, i32), ProtoError> {
    if bytes.len() != 8 {
        return Err(ProtoError::WrongSize(bytes.len()));
    }
    let t = u16::from_le_bytes([bytes[0], bytes[1]]);
    let a = u16::from_le_bytes([bytes[2], bytes[3]]);
    let b = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    Ok((t, a, b))
}

fn flag(b: i32) -> Result<bool, ProtoError> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ProtoError::BadValue),
    }
}

impl FromApp {
    pub fn encode(self) -> [u8; 8] {
        match self {
            FromApp::Hello { version } => pack(1, version, 0),
            FromApp::Frame { buffer } => pack(2, buffer, 0),
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<FromApp, ProtoError> {
        let (t, a, _b) = unpack(bytes)?;
        match t {
            1 => Ok(FromApp::Hello { version: a }),
            2 => Ok(FromApp::Frame { buffer: a }),
            other => Err(ProtoError::UnknownType(other)),
        }
    }
}

impl ToApp {
    pub fn encode(self) -> [u8; 8] {
        match self {
            ToApp::Welcome => pack(101, 1, 0),
            ToApp::Release { buffer } => pack(102, buffer, 0),
            ToApp::Key { key, down } => pack(103, key, i32::from(down)),
            ToApp::Wheel { clicks } => pack(104, 0, clicks),
            ToApp::Close => pack(105, 0, 0),
            ToApp::Visible { visible } => pack(106, 0, i32::from(visible)),
            ToApp::Quiet => pack(107, 0, 0),
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<ToApp, ProtoError> {
        let (t, a, b) = unpack(bytes)?;
        match t {
            101 => Ok(ToApp::Welcome),
            102 => Ok(ToApp::Release { buffer: a }),
            103 => Ok(ToApp::Key {
                key: a,
                down: flag(b)?,
            }),
            104 => Ok(ToApp::Wheel { clicks: b }),
            105 => Ok(ToApp::Close),
            106 => Ok(ToApp::Visible { visible: flag(b)? }),
            107 => Ok(ToApp::Quiet),
            other => Err(ProtoError::UnknownType(other)),
        }
    }
}
