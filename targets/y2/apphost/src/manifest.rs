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
    /// The app asked for sound.
    pub sound: bool,
    /// The file the app wants to be handed from the storage before each start.
    pub key_file: Option<String>,
    /// The documents the app can be handed, one at a start.
    pub opens: Option<Opens>,
}

/// Which files an app can be handed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opens {
    /// The folder they are in, at the top of a storage.
    pub folder: String,
    /// What their names end in, after a dot, in lower case.
    pub types: Vec<String>,
}

impl Opens {
    /// Whether a file of this name may be handed to the app: 1 to 255 bytes, no
    /// slash or control character, and one of `types` at its end, in any case.
    pub fn accepts(&self, _name: &str) -> bool {
        todo!()
    }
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
    /// A key is there more than once.
    RepeatedField(&'static str),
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
    /// `exec` is not a plain relative path.
    BadExec,
    /// `arch` is not the installer's own architecture.
    WrongArch,
    /// `abi` is not 1.
    WrongAbi(u64),
    /// `build` is not the first 8 characters of `payload_sha256`.
    BuildMismatch,
    /// `payload_sha256` is not exactly 64 lower-case hex digits.
    BadSha256,
    /// `key_file` does not match `[a-z0-9][a-z0-9_-]{0,63}`.
    BadKeyFile,
    /// `opens.folder` is not a plain name of 1 to 64 characters.
    BadOpensFolder,
    /// `opens.types` is not 1 to 16 different `[a-z0-9]{1,8}`.
    BadOpensTypes,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use ManifestError::*;
        match self {
            TooLarge => f.write_str("the app's manifest is too large"),
            NotJson | NotObject => f.write_str("the app's manifest is damaged"),
            // Quoted and escaped, as the name comes from the file.
            UnknownField(key) => write!(
                f,
                "the app's manifest has an unknown field \"{}\"",
                key.escape_debug()
            ),
            RepeatedField(key) => write!(f, "the app's manifest has {key} twice"),
            MissingField(key) => write!(f, "the app's manifest has no {key}"),
            WrongType(key) => write!(f, "the app's manifest has a bad {key}"),
            WrongSchema(n) => write!(f, "the app uses an unknown format (schema {n})"),
            BadId => f.write_str("the app's id is not valid"),
            ReservedId => f.write_str("the app's id is reserved"),
            BadName => f.write_str("the app's name is not valid"),
            BadVersion => f.write_str("the app's version is not valid"),
            BadExec => f.write_str("the app's program path is not valid"),
            WrongArch => f.write_str("this app is for another kind of device"),
            WrongAbi(n) => write!(f, "this app needs another version of the app host ({n})"),
            BuildMismatch => f.write_str("the app's build does not match its hash"),
            BadSha256 => f.write_str("the app's hash is not valid"),
            BadKeyFile => f.write_str("the app's key file name is not valid"),
            BadOpensFolder => f.write_str("the app's document folder is not valid"),
            BadOpensTypes => f.write_str("the app's document types are not valid"),
        }
    }
}

impl std::error::Error for ManifestError {}

const MAX_BYTES: usize = 8128;

const REQUIRED: [&str; 10] = [
    "schema",
    "id",
    "name",
    "version",
    "build",
    "abi",
    "arch",
    "exec",
    "payload_size",
    "payload_sha256",
];

/// Only to learn whether `sound` is there twice, as a `Value` keeps the last
/// of a repeated key.
#[derive(serde::Deserialize)]
struct SoundOnce {
    #[serde(rename = "sound")]
    _sound: Option<serde::de::IgnoredAny>,
}

/// The same for `key_file`.
#[derive(serde::Deserialize)]
struct KeyFileOnce {
    #[serde(rename = "key_file")]
    _key_file: Option<serde::de::IgnoredAny>,
}

/// The architecture this installer runs on: armv7hf on the player, x86_64 in host tests.
#[cfg(target_arch = "x86_64")]
const ARCH: &str = "x86_64";
#[cfg(not(target_arch = "x86_64"))]
const ARCH: &str = "armv7hf";

impl Manifest {
    /// Parses and checks manifest bytes. Trailing newlines are allowed.
    pub fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
        if bytes.len() > MAX_BYTES {
            return Err(ManifestError::TooLarge);
        }
        let value: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|_| ManifestError::NotJson)?;
        let serde_json::Value::Object(obj) = value else {
            return Err(ManifestError::NotObject);
        };
        // The bytes are an object, so only a second `sound` can fail here.
        if serde_json::from_slice::<SoundOnce>(bytes).is_err() {
            return Err(ManifestError::RepeatedField("sound"));
        }
        if serde_json::from_slice::<KeyFileOnce>(bytes).is_err() {
            return Err(ManifestError::RepeatedField("key_file"));
        }
        let known = |key: &str| matches!(key, "sound" | "key_file") || REQUIRED.contains(&key);
        if let Some(key) = obj.keys().find(|k| !known(k)) {
            return Err(ManifestError::UnknownField(key.clone()));
        }
        for key in REQUIRED {
            if !obj.contains_key(key) {
                return Err(ManifestError::MissingField(key));
            }
        }

        let schema = u64_of(&obj, "schema")?;
        if schema != 1 {
            return Err(ManifestError::WrongSchema(schema));
        }

        let id = str_of(&obj, "id")?;
        if !valid_id(id) {
            return Err(ManifestError::BadId);
        }
        if reserved_id(id) {
            return Err(ManifestError::ReservedId);
        }

        let name = str_of(&obj, "name")?;
        if !(1..=32).contains(&name.chars().count()) || name.chars().any(char::is_control) {
            return Err(ManifestError::BadName);
        }

        let version = str_of(&obj, "version")?;
        if !valid_version(version) {
            return Err(ManifestError::BadVersion);
        }

        let sha = str_of(&obj, "payload_sha256")?;
        if !valid_sha256(sha) {
            return Err(ManifestError::BadSha256);
        }
        let build = str_of(&obj, "build")?;
        if sha.get(..8) != Some(build) {
            return Err(ManifestError::BuildMismatch);
        }

        let abi = u64_of(&obj, "abi")?;
        if abi != 1 {
            return Err(ManifestError::WrongAbi(abi));
        }

        let arch = str_of(&obj, "arch")?;
        if arch != ARCH {
            return Err(ManifestError::WrongArch);
        }

        let exec = str_of(&obj, "exec")?;
        if !valid_exec(exec) {
            return Err(ManifestError::BadExec);
        }

        let payload_size = u64_of(&obj, "payload_size")?;

        let sound = match obj.get("sound") {
            None => false,
            Some(serde_json::Value::Bool(true)) => true,
            Some(_) => return Err(ManifestError::WrongType("sound")),
        };

        let key_file = match obj.get("key_file") {
            None => None,
            Some(serde_json::Value::String(name)) if valid_key_file(name) => Some(name.clone()),
            Some(serde_json::Value::String(_)) => return Err(ManifestError::BadKeyFile),
            Some(_) => return Err(ManifestError::WrongType("key_file")),
        };

        Ok(Manifest {
            schema: 1,
            id: id.to_string(),
            name: name.to_string(),
            version: version.to_string(),
            build: build.to_string(),
            abi: 1,
            arch: arch.to_string(),
            exec: exec.to_string(),
            payload_size,
            payload_sha256: sha.to_string(),
            sound,
            key_file,
            opens: None,
        })
    }
}

fn str_of<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    key: &'static str,
) -> Result<&'a str, ManifestError> {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or(ManifestError::WrongType(key))
}

fn u64_of(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &'static str,
) -> Result<u64, ManifestError> {
    obj.get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or(ManifestError::WrongType(key))
}

/// Names that are taken below the root of all apps.
pub(crate) fn reserved_id(s: &str) -> bool {
    matches!(s, "state" | "y2player")
}

/// `[a-z0-9][a-z0-9-]{0,31}`
pub(crate) fn valid_id(s: &str) -> bool {
    let mut chars = s.chars();
    let first_ok = matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && s.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `[a-z0-9][a-z0-9_-]{0,63}`
fn valid_key_file(s: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    s.len() <= 64
        && s.bytes().next().is_some_and(plain)
        && s.bytes().all(|b| plain(b) || matches!(b, b'_' | b'-'))
}

/// `[0-9A-Za-z.+-]{1,32}`
fn valid_version(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
}

/// Exactly 64 lower-case hex digits.
fn valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Relative, non-empty, and without `..` components.
fn valid_exec(s: &str) -> bool {
    !s.split('/').any(|part| matches!(part, "" | "." | ".."))
}
