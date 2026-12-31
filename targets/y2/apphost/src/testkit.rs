//! Makes keys and signed `.run` files for tests, good ones and bad ones.
//! Only built with the `testkit` feature.

use crate::bundle::{
    openssl_command, sha256, PrivateDir, HEADER_LEN, MANIFEST_LEN, OPENSSL, SIGNATURE_LEN, STUB_LEN,
};
use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The stub a real `.run` file starts with.
const STUB: &str = "#!/bin/sh\n\
command -v mogrix-app >/dev/null || { echo \"This player needs the mogrix app host.\" >&2; exit 1; }\n\
exec mogrix-app install \"$0\"\n";

/// One test of this test program as a process of its own, killed when dropped.
/// It is not an app: it may have a socket for others to connect to.
#[derive(Debug)]
pub struct Helper(Child);

impl Helper {
    /// Runs `test` in `home`, with its output in `log` there. It finds
    /// `folder` in `MOGRIX_APP_DIR`, and its input ends with this process.
    pub fn start(test: &str, folder: &Path, home: &Path) -> io::Result<Helper> {
        let log = fs::File::create(home.join("log"))?;
        let libraries = std::env::var_os("LD_LIBRARY_PATH");
        Command::new(std::env::current_exe()?)
            .args(["--exact", test, "--nocapture"])
            .env_clear()
            .envs(libraries.map(|at| ("LD_LIBRARY_PATH", at)))
            .env("MOGRIX_APP_DIR", folder)
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .map(Helper)
    }

    pub fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A fresh Ed25519 key pair, removed when dropped.
#[derive(Debug)]
pub struct TestKey {
    dir: PrivateDir,
    public: PathBuf,
}

impl TestKey {
    pub fn new() -> io::Result<TestKey> {
        let dir = PrivateDir::new()?;
        let private = dir.path("private.pem");
        let public = dir.path("app-key.pub");
        run(&["genpkey", "-algorithm", "ed25519", "-out"], &[&private])?;
        run(
            &["pkey", "-pubout", "-in"],
            &[&private, Path::new("-out"), &public],
        )?;
        Ok(TestKey { dir, public })
    }

    /// The public key file, to give to `Bundle::open`.
    pub fn public(&self) -> &Path {
        &self.public
    }

    fn sign(&self, message: &[u8]) -> io::Result<Vec<u8>> {
        let work = PrivateDir::new()?;
        let input = work.write("message", message)?;
        let signature = work.path("signature");
        run(
            &["pkeyutl", "-sign", "-rawin", "-inkey"],
            &[
                &self.dir.path("private.pem"),
                Path::new("-in"),
                &input,
                Path::new("-out"),
                &signature,
            ],
        )?;
        fs::read(signature)
    }
}

fn run(args: &[&str], paths: &[&Path]) -> io::Result<()> {
    let status = openssl_command(Path::new(OPENSSL))
        .args(args)
        .args(paths)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("openssl {args:?}: {status}")))
    }
}

/// Describes a `.run` file. What is not set is that of a good bundle.
#[derive(Debug, Clone)]
pub struct Builder {
    id: String,
    name: String,
    version: String,
    arch: String,
    exec: String,
    key_file: Option<String>,
    opens: Option<serde_json::Value>,
    reads: bool,
    sound: bool,
    fields: Vec<(String, serde_json::Value)>,
    files: Vec<(String, Vec<u8>)>,
    stub: Vec<u8>,
    tar: Option<Vec<u8>>,
    payload: Option<Vec<u8>>,
    payload_size: Option<u64>,
    payload_sha256: Option<String>,
    trailing: Vec<u8>,
}

impl Default for Builder {
    fn default() -> Builder {
        let arch = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else {
            "armv7hf"
        };
        Builder {
            id: "testapp".into(),
            name: "Test App".into(),
            version: "1.0.0".into(),
            arch: arch.into(),
            exec: "bin/testapp".into(),
            key_file: None,
            opens: None,
            reads: false,
            sound: false,
            fields: Vec::new(),
            files: Vec::new(),
            stub: STUB.into(),
            tar: None,
            payload: None,
            payload_size: None,
            payload_sha256: None,
            trailing: Vec::new(),
        }
    }
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    pub fn id(mut self, id: &str) -> Builder {
        self.id = id.into();
        self
    }

    pub fn name(mut self, name: &str) -> Builder {
        self.name = name.into();
        self
    }

    pub fn version(mut self, version: &str) -> Builder {
        self.version = version.into();
        self
    }

    pub fn arch(mut self, arch: &str) -> Builder {
        self.arch = arch.into();
        self
    }

    pub fn exec(mut self, exec: &str) -> Builder {
        self.exec = exec.into();
        self
    }

    /// Adds a regular file. It has mode 755 if its path is `exec`, else 644.
    pub fn file(mut self, path: &str, contents: &[u8]) -> Builder {
        self.files.push((path.into(), contents.to_vec()));
        self
    }

    /// Names the key file the app wants.
    pub fn key_file(mut self, name: &str) -> Builder {
        self.key_file = Some(name.into());
        self
    }

    /// The app can be handed documents of these types from this folder.
    pub fn opens(mut self, folder: &str, types: &[&str]) -> Builder {
        self.opens = Some(serde_json::json!({ "folder": folder, "types": types }));
        self
    }

    /// The app may read the SD card.
    pub fn reads(mut self) -> Builder {
        self.reads = true;
        self
    }

    /// The app wants sound.
    pub fn sound(mut self) -> Builder {
        self.sound = true;
        self
    }

    /// Puts this into the manifest as it is, in place of what is there under that name.
    pub fn field(mut self, name: &str, value: impl Into<serde_json::Value>) -> Builder {
        self.fields.push((name.into(), value.into()));
        self
    }

    /// Replaces the `sh` stub.
    pub fn stub(mut self, stub: &[u8]) -> Builder {
        self.stub = stub.to_vec();
        self
    }

    /// Uses these bytes as the tar stream, which is then compressed, in place of
    /// the files. For entries `file` cannot make, such as links.
    pub fn tar(mut self, tar: &[u8]) -> Builder {
        self.tar = Some(tar.to_vec());
        self
    }

    /// Uses these bytes as the payload itself, in place of the `tar.gz`.
    pub fn payload(mut self, payload: &[u8]) -> Builder {
        self.payload = Some(payload.to_vec());
        self
    }

    /// Signs this size instead of the payload's.
    pub fn payload_size(mut self, size: u64) -> Builder {
        self.payload_size = Some(size);
        self
    }

    /// Signs this hash instead of the payload's. `build` follows it.
    pub fn payload_sha256(mut self, sha256: &str) -> Builder {
        self.payload_sha256 = Some(sha256.into());
        self
    }

    /// Adds bytes after the payload.
    pub fn trailing(mut self, bytes: &[u8]) -> Builder {
        self.trailing = bytes.to_vec();
        self
    }

    /// The bytes of the `.run` file, signed with `key`.
    pub fn build(&self, key: &TestKey) -> io::Result<Vec<u8>> {
        let payload = match &self.payload {
            Some(payload) => payload.clone(),
            None => self.tar_gz()?,
        };
        let hash = match &self.payload_sha256 {
            Some(hash) => hash.clone(),
            None => sha256(Path::new(OPENSSL), payload.as_slice())?,
        };
        let mut manifest = serde_json::json!({
            "schema": 1,
            "id": self.id,
            "name": self.name,
            "version": self.version,
            "build": hash.get(..8).unwrap_or(&hash),
            "abi": 1,
            "arch": self.arch,
            "exec": self.exec,
            "payload_size": self.payload_size.unwrap_or(payload.len() as u64),
            "payload_sha256": hash,
        });
        if let Some(name) = &self.key_file {
            manifest["key_file"] = name.as_str().into();
        }
        if let (Some(opens), Some(manifest)) = (&self.opens, manifest.as_object_mut()) {
            manifest.insert("opens".to_owned(), opens.clone());
        }
        if let (true, Some(manifest)) = (self.reads, manifest.as_object_mut()) {
            manifest.insert("reads".to_owned(), "sd".into());
        }
        if self.sound {
            manifest["sound"] = true.into();
        }
        if let Some(manifest) = manifest.as_object_mut() {
            manifest.extend(self.fields.iter().cloned());
        }
        let manifest = padded(&serde_json::to_vec(&manifest)?, MANIFEST_LEN)?;
        let signature = key.sign(&manifest)?;
        if signature.len() != SIGNATURE_LEN {
            return Err(io::Error::other("the signature is not 64 bytes"));
        }

        let mut run = Vec::with_capacity(HEADER_LEN + payload.len() + self.trailing.len());
        run.extend(padded(&self.stub, STUB_LEN)?);
        run.extend(signature);
        run.extend(manifest);
        run.extend(payload);
        run.extend(&self.trailing);
        Ok(run)
    }

    /// Writes the `.run` file to `path`.
    pub fn write(&self, key: &TestKey, path: &Path) -> io::Result<()> {
        fs::write(path, self.build(key)?)
    }

    fn tar_gz(&self) -> io::Result<Vec<u8>> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        match &self.tar {
            Some(tar) => gz.write_all(tar)?,
            None => {
                let mut tar = tar::Builder::new(&mut gz);
                for (path, contents) in &self.files {
                    let mut header = tar::Header::new_gnu();
                    header.set_size(contents.len() as u64);
                    header.set_mode(if *path == self.exec { 0o755 } else { 0o644 });
                    tar.append_data(&mut header, path, contents.as_slice())?;
                }
                tar.finish()?;
            }
        }
        gz.finish()
    }
}

/// `bytes`, then newlines up to `len`.
fn padded(bytes: &[u8], len: usize) -> io::Result<Vec<u8>> {
    if bytes.len() > len {
        return Err(io::Error::other(format!(
            "{} bytes do not fit in {len}",
            bytes.len()
        )));
    }
    let mut out = bytes.to_vec();
    out.resize(len, b'\n');
    Ok(out)
}
