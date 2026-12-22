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
}

impl FromApp {
    pub fn encode(self) -> [u8; 8] {
        todo!()
    }

    pub fn decode(bytes: &[u8]) -> Result<FromApp, ProtoError> {
        todo!()
    }
}

impl ToApp {
    pub fn encode(self) -> [u8; 8] {
        todo!()
    }

    pub fn decode(bytes: &[u8]) -> Result<ToApp, ProtoError> {
        todo!()
    }
}
