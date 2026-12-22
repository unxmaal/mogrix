//! Manifest: the JSON header of a `.run` file (bytes 8256 to 16383).

/// A parsed and checked manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub build: String,
    pub abi: u32,
    pub arch: String,
    pub exec: String,
    pub payload_size: u64,
    pub payload_sha256: String,
}

/// Why a manifest was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// More than 8128 bytes.
    TooLarge,
    /// Not valid JSON.
    NotJson,
    /// JSON, but not an object.
    NotObject,
    /// A key the schema does not define.
    UnknownField(String),
    /// A required key is absent.
    MissingField(&'static str),
    /// A key holds a value of the wrong JSON type.
    WrongType(&'static str),
    /// `schema` is not 1.
    WrongSchema(u64),
    /// `id` does not match `[a-z0-9][a-z0-9-]{0,31}`.
    BadId,
    /// `id` is `state` or `y2player`.
    ReservedId,
    /// `name` is empty, longer than 32 characters, or has a control character.
    BadName,
    /// `version` does not match `[0-9A-Za-z.+-]{1,32}`.
    BadVersion,
    /// `exec` is empty, absolute, or contains `..`.
    BadExec,
    /// `arch` is not the installer's own architecture.
    WrongArch,
    /// `abi` is not 1.
    WrongAbi(u64),
    /// `build` is not the first 8 characters of `payload_sha256`.
    BuildMismatch,
    /// `payload_sha256` is not exactly 64 lower-case hex digits.
    BadSha256,
}

impl Manifest {
    /// Parses and checks manifest bytes. Trailing newlines are allowed.
    pub fn parse(_bytes: &[u8]) -> Result<Manifest, ManifestError> {
        todo!()
    }
}
