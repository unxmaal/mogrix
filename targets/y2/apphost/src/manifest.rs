//! Manifest: the JSON header of a `.run` file (bytes 8256 to 16383).

use crate::spawn::Gives;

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
    /// The app may read what is on the SD card.
    pub reads: bool,
    /// The radios whose surroundings the app may see.
    pub near: Near,
    /// The app may use the network. One with a `key_file` may without asking: before
    /// there was `network`, those were the apps that needed it.
    pub network: bool,
}

/// What an app may see near the player. Nothing, unless it asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Near {
    pub wifi: bool,
    pub bluetooth: bool,
}

impl Near {
    pub fn any(self) -> bool {
        self.wifi || self.bluetooth
    }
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
    pub fn accepts(&self, name: &str) -> bool {
        let end = name.rsplit_once('.').map(|(_, end)| end);
        plain_file_name(name)
            && end.is_some_and(|end| self.types.iter().any(|t| t.eq_ignore_ascii_case(end)))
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
    /// `reads` is not `sd`.
    BadReads,
    /// `near` is not one or both of `wifi` and `bluetooth`.
    BadNear,
}

impl ManifestError {
    /// Whether the manifest asks for what this version does not know and a later one may.
    pub fn is_newer(&self) -> bool {
        use ManifestError::{BadNear, BadReads, UnknownField, WrongAbi, WrongSchema};
        match self {
            WrongSchema(n) | WrongAbi(n) => *n > 1,
            UnknownField(_) | BadReads | BadNear => true,
            _ => false,
        }
    }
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
            BadReads => f.write_str("what the app wants to read is not valid"),
            BadNear => f.write_str("what the app wants to find nearby is not valid"),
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

/// The same for `opens`.
#[derive(serde::Deserialize)]
struct OpensOnce {
    #[serde(rename = "opens")]
    _opens: Option<serde::de::IgnoredAny>,
}

/// The same for `reads`.
#[derive(serde::Deserialize)]
struct ReadsOnce {
    #[serde(rename = "reads")]
    _reads: Option<serde::de::IgnoredAny>,
}

/// The same for `near`.
#[derive(serde::Deserialize)]
struct NearOnce {
    #[serde(rename = "near")]
    _near: Option<serde::de::IgnoredAny>,
}

/// The same for `network`.
#[derive(serde::Deserialize)]
struct NetworkOnce {
    #[serde(rename = "network")]
    _network: Option<serde::de::IgnoredAny>,
}

/// The same for what is in `opens`, which must be an object.
#[derive(serde::Deserialize)]
struct InOpens<T> {
    #[serde(rename = "opens")]
    _opens: T,
}

#[derive(serde::Deserialize)]
struct FolderOnce {
    #[serde(rename = "folder")]
    _folder: Option<serde::de::IgnoredAny>,
}

#[derive(serde::Deserialize)]
struct TypesOnce {
    #[serde(rename = "types")]
    _types: Option<serde::de::IgnoredAny>,
}

/// The architecture this installer runs on: armv7hf on the player, x86_64 in host tests.
#[cfg(target_arch = "x86_64")]
const ARCH: &str = "x86_64";
#[cfg(not(target_arch = "x86_64"))]
const ARCH: &str = "armv7hf";

impl Manifest {
    /// What the app may do beyond what every app may, in one sentence for the owner. Empty
    /// if that is nothing.
    pub fn may(&self) -> String {
        let network = self.network.then(|| "use the network".to_owned());
        let reads = self.reads.then(|| "read the SD card".to_owned());
        let near = match self.near {
            Near { wifi, bluetooth } if wifi && bluetooth => Some("Wi-Fi and Bluetooth devices"),
            Near { wifi: true, .. } => Some("Wi-Fi networks"),
            Near { bluetooth, .. } => bluetooth.then_some("Bluetooth devices"),
        };
        let near = near.map(|what| format!("see {what} near you"));
        let opens = self.opens.as_ref();
        let opens = opens.map(|opens| format!("open files in {}", opens.folder));
        let may: Vec<String> = [network, reads, near, opens]
            .into_iter()
            .flatten()
            .collect();
        match may.split_last() {
            None => String::new(),
            Some((only, [])) => format!("Can {only}."),
            Some((last, others)) => format!("Can {} and {last}.", others.join(", ")),
        }
    }

    /// What its host has to make for the app.
    pub fn gives(&self) -> Gives {
        Gives {
            sound: self.sound,
            reads: self.reads,
            near: self.near.any(),
        }
    }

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
        if serde_json::from_slice::<OpensOnce>(bytes).is_err() {
            return Err(ManifestError::RepeatedField("opens"));
        }
        if serde_json::from_slice::<ReadsOnce>(bytes).is_err() {
            return Err(ManifestError::RepeatedField("reads"));
        }
        if serde_json::from_slice::<NearOnce>(bytes).is_err() {
            return Err(ManifestError::RepeatedField("near"));
        }
        if serde_json::from_slice::<NetworkOnce>(bytes).is_err() {
            return Err(ManifestError::RepeatedField("network"));
        }
        let known = |key: &str| {
            matches!(
                key,
                "sound" | "key_file" | "opens" | "reads" | "near" | "network"
            ) || REQUIRED.contains(&key)
        };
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

        let opens = match obj.get("opens") {
            None => None,
            Some(serde_json::Value::Object(opens)) => {
                if serde_json::from_slice::<InOpens<FolderOnce>>(bytes).is_err() {
                    return Err(ManifestError::RepeatedField("opens.folder"));
                }
                if serde_json::from_slice::<InOpens<TypesOnce>>(bytes).is_err() {
                    return Err(ManifestError::RepeatedField("opens.types"));
                }
                Some(opens_of(opens)?)
            }
            Some(_) => return Err(ManifestError::WrongType("opens")),
        };

        let reads = match obj.get("reads") {
            None => false,
            Some(serde_json::Value::String(what)) if what == "sd" => true,
            Some(serde_json::Value::String(_)) => return Err(ManifestError::BadReads),
            Some(_) => return Err(ManifestError::WrongType("reads")),
        };

        let near = match obj.get("near") {
            None => Near::default(),
            Some(value) => near_of(value)?,
        };

        let network = match obj.get("network") {
            None => key_file.is_some(),
            Some(serde_json::Value::Bool(true)) => true,
            Some(_) => return Err(ManifestError::WrongType("network")),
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
            opens,
            reads,
            near,
            network,
        })
    }
}

fn near_of(value: &serde_json::Value) -> Result<Near, ManifestError> {
    let names: Vec<&str> = value
        .as_array()
        .and_then(|names| names.iter().map(serde_json::Value::as_str).collect())
        .ok_or(ManifestError::WrongType("near"))?;
    let mut near = Near::default();
    for name in names {
        let radio = match name {
            "wifi" => &mut near.wifi,
            "bluetooth" => &mut near.bluetooth,
            _ => return Err(ManifestError::BadNear),
        };
        if std::mem::replace(radio, true) {
            return Err(ManifestError::BadNear);
        }
    }
    near.any().then_some(near).ok_or(ManifestError::BadNear)
}

fn opens_of(obj: &serde_json::Map<String, serde_json::Value>) -> Result<Opens, ManifestError> {
    if let Some(key) = obj
        .keys()
        .find(|k| !matches!(k.as_str(), "folder" | "types"))
    {
        return Err(ManifestError::UnknownField(format!("opens.{key}")));
    }
    let folder = obj
        .get("folder")
        .ok_or(ManifestError::MissingField("opens.folder"))?
        .as_str()
        .ok_or(ManifestError::WrongType("opens.folder"))?;
    if !valid_folder(folder) {
        return Err(ManifestError::BadOpensFolder);
    }
    let types: Vec<String> = obj
        .get("types")
        .ok_or(ManifestError::MissingField("opens.types"))?
        .as_array()
        .and_then(|types| types.iter().map(|t| Some(t.as_str()?.to_owned())).collect())
        .ok_or(ManifestError::WrongType("opens.types"))?;
    let different: std::collections::BTreeSet<_> = types.iter().collect();
    if !(1..=16).contains(&types.len())
        || different.len() != types.len()
        || !types.iter().all(|t| valid_type(t))
    {
        return Err(ManifestError::BadOpensTypes);
    }
    Ok(Opens {
        folder: folder.to_owned(),
        types,
    })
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

/// One plain name of 1 to 64 characters, not hidden, without a space at an end.
fn valid_folder(s: &str) -> bool {
    (1..=64).contains(&s.chars().count())
        && !s.starts_with(['.', ' '])
        && !s.ends_with(' ')
        && !s.chars().any(|c| c == '/' || c.is_control())
}

/// `[a-z0-9]{1,8}`
fn valid_type(s: &str) -> bool {
    (1..=8).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The name of a file in some folder, of at most 255 bytes, that can be shown.
pub(crate) fn plain_file_name(s: &str) -> bool {
    (1..=255).contains(&s.len())
        && !matches!(s, "." | "..")
        && !s.chars().any(|c| c == '/' || c.is_control())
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
