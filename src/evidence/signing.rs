//! Ed25519 signing shared by authority records and evidence receipts.
//!
//! What this gives you: a third party who holds the PUBLIC key can check that a record was
//! signed by whoever held the matching secret key, and that no byte of it changed since.
//! What it does not give you: proof that the signed statement is true, and protection from
//! a process that can read the secret key (see `docs/RECEIPT-SIGNING.md`).
//!
//! Key handling:
//! - One key per user, generated on first use, stored in the per-user state directory
//!   (never inside a project checkout) as 64 lowercase hex characters plus LF, mode 0600.
//! - The public key is written next to it in the same format (64 hex + LF).
//! - The key ID is the SHA-256 of the 32 raw public-key bytes, as lowercase hex.
//! - The secret is never printed, logged, put in an error message or `Debug` output.
//! - Verification uses `verify_strict`, which rejects small-order keys and malleable
//!   signatures.

use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const ALGORITHM: &str = "ed25519";
const SECRET_FILE: &str = "signing-key.hex";
const PUBLIC_FILE: &str = "signing-key.pub";
/// Environment override for the state directory; also what the tests use.
pub const STATE_DIR_ENV: &str = "YANA_STATE_DIR";

// ── hex ────────────────────────────────────────────────────────────────────

pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Strict decoder: only lowercase hex, exactly `expected_len` bytes.
pub fn from_hex(text: &str, expected_len: usize) -> Result<Vec<u8>> {
    if text.len() != expected_len * 2 {
        bail!("expected {} lowercase hex characters, got {}", expected_len * 2, text.len());
    }
    let mut out = Vec::with_capacity(expected_len);
    let bytes = text.as_bytes();
    for pair in bytes.chunks_exact(2) {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Ok(out)
}

fn nibble(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => bail!("not lowercase hex"),
    }
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    to_hex(&sha256(bytes))
}

/// 128 random bits from the operating system, as 32 lowercase hex characters.
pub fn random_id_hex() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("operating system random source failed: {error}"))?;
    Ok(to_hex(&bytes))
}

// ── canonical bytes ────────────────────────────────────────────────────────

/// Builds the exact bytes that get signed. Every field is `name:<byte length>:<bytes>` and a
/// LF, so no value, whatever it contains, can be mistaken for a different field layout.
/// The first line is a domain tag, so a signature for one record kind is never valid for
/// another.
pub struct Canonical(Vec<u8>);

impl Canonical {
    pub fn new(domain: &str) -> Self {
        let mut bytes = Vec::with_capacity(256);
        bytes.extend_from_slice(domain.as_bytes());
        bytes.push(b'\n');
        Self(bytes)
    }

    pub fn text(mut self, name: &str, value: &str) -> Self {
        debug_assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
        self.0.extend_from_slice(format!("{name}:{}:", value.len()).as_bytes());
        self.0.extend_from_slice(value.as_bytes());
        self.0.push(b'\n');
        self
    }

    pub fn optional(mut self, name: &str, value: Option<&str>) -> Self {
        match value {
            Some(value) => self.text(name, value),
            None => {
                self.0.extend_from_slice(format!("{name}:-\n").as_bytes());
                self
            }
        }
    }

    pub fn finish(self) -> Vec<u8> {
        self.0
    }
}

/// Canonical form of an argument vector: each argument is its length as a big-endian u64,
/// then its bytes. `["a b"]` and `["a", "b"]` therefore hash differently.
pub fn canonical_argv(args: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for arg in args {
        out.extend_from_slice(&(arg.len() as u64).to_be_bytes());
        out.extend_from_slice(arg.as_bytes());
    }
    out
}

// ── keys ───────────────────────────────────────────────────────────────────

pub struct Signer {
    key: SigningKey,
    key_id: String,
}

impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Signer {{ key_id: {} }}", self.key_id)
    }
}

pub fn key_id(public: &VerifyingKey) -> String {
    sha256_hex(public.as_bytes())
}

impl Signer {
    fn from_secret(secret: [u8; 32]) -> Self {
        let key = SigningKey::from_bytes(&secret);
        let key_id = key_id(&key.verifying_key());
        Self { key, key_id }
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn public_key(&self) -> VerifyingKey {
        self.key.verifying_key()
    }

    /// Signature over `message` as 128 lowercase hex characters.
    pub fn sign_hex(&self, message: &[u8]) -> String {
        to_hex(&self.key.sign(message).to_bytes())
    }
}

/// Checks `signature_hex` over `message` with `verify_strict`.
pub fn verify_hex(public: &VerifyingKey, message: &[u8], signature_hex: &str) -> Result<()> {
    let bytes = from_hex(signature_hex, 64).context("signature is not 128 lowercase hex characters")?;
    let array: [u8; 64] = bytes.try_into().map_err(|_| anyhow::anyhow!("signature has the wrong length"))?;
    let signature = Signature::from_bytes(&array);
    public
        .verify_strict(message, &signature)
        .map_err(|_| anyhow::anyhow!("signature does not match"))
}

/// Reads a public key file: exactly 64 lowercase hex characters and one LF.
pub fn read_public_key_file(path: &Path) -> Result<VerifyingKey> {
    let text = fs::read_to_string(path).with_context(|| format!("cannot read public key {}", path.display()))?;
    let Some(hex) = text.strip_suffix('\n') else {
        bail!("public key {} must end with a single LF", path.display());
    };
    let bytes = from_hex(hex, 32).with_context(|| format!("public key {} is malformed", path.display()))?;
    let array: [u8; 32] = bytes.try_into().map_err(|_| anyhow::anyhow!("public key has the wrong length"))?;
    VerifyingKey::from_bytes(&array).map_err(|_| anyhow::anyhow!("public key {} is not a valid Ed25519 point", path.display()))
}

pub fn public_key_text(public: &VerifyingKey) -> String {
    format!("{}\n", to_hex(public.as_bytes()))
}

// ── state directory and key storage ────────────────────────────────────────

/// Per-user directory that holds the signing key. Never inside a project checkout.
pub fn state_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(STATE_DIR_ENV).filter(|v| !v.is_empty()) {
        return check_override(&PathBuf::from(dir));
    }
    #[cfg(test)]
    {
        // Unit tests must never create a key in the developer's real home.
        Ok(std::env::temp_dir().join(format!("yana-test-state-{}", std::process::id())))
    }
    #[cfg(not(test))]
    {
        if let Some(base) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(base).join("yana-ai"));
        }
        #[cfg(windows)]
        if let Some(base) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(base).join("yana-ai"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(home).join(".local").join("state").join("yana-ai"));
        }
        bail!("cannot find a per-user state directory: set {STATE_DIR_ENV}")
    }
}

pub fn public_key_path() -> Result<PathBuf> {
    Ok(state_dir()?.join(PUBLIC_FILE))
}

/// `YANA_STATE_DIR` must name a place outside any checkout: absolute, no `..`, not
/// under the current directory and with no `.git` in it or above it. A key inside the
/// project is a key the project's own tools (and the agent) can reach and commit.
/// The checks run on the path with every symlink resolved, and that resolved path is
/// what is returned and used, so a link in any ancestor cannot move the key into a checkout.
fn check_override(dir: &Path) -> Result<PathBuf> {
    if !dir.is_absolute() || dir.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        bail!("{STATE_DIR_ENV} must be an absolute path without `..`: {}", dir.display());
    }
    let resolved = resolve_existing_prefix(dir)?;
    let in_checkout = std::env::current_dir().and_then(fs::canonicalize).map_or(true, |cwd| resolved.starts_with(cwd))
        || resolved.ancestors().any(|ancestor| ancestor.join(".git").exists());
    if in_checkout {
        bail!("{STATE_DIR_ENV} must be outside any project checkout: {} (resolves to {})", dir.display(), resolved.display());
    }
    Ok(resolved)
}

/// Canonicalizes the longest prefix of `path` that exists and appends the rest. The rest
/// does not exist yet, so it holds no links.
pub(crate) fn resolve_existing_prefix(path: &Path) -> Result<PathBuf> {
    let mut rest = Vec::new();
    let mut probe = path;
    loop {
        match fs::canonicalize(probe) {
            Ok(mut resolved) => {
                resolved.extend(rest.iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let (Some(parent), Some(name)) = (probe.parent(), probe.file_name()) else {
                    bail!("cannot resolve {STATE_DIR_ENV}: {}", path.display());
                };
                rest.push(name.to_os_string());
                probe = parent;
            }
            Err(error) => return Err(error).with_context(|| format!("cannot resolve {STATE_DIR_ENV}: {}", path.display())),
        }
    }
}

/// On Unix the state directory must belong to the current user and not be writable by
/// group or others, or someone else could swap the key or the checkpoints under us.
#[cfg(unix)]
fn check_dir_owner_and_mode(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir).with_context(|| format!("cannot inspect state directory {}", dir.display()))?;
    if !meta.file_type().is_dir() {
        bail!("state directory {} must be a real directory (not a link)", dir.display());
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    if meta.uid() != unsafe { libc::geteuid() } {
        bail!("state directory {} is owned by another user", dir.display());
    }
    if meta.mode() & 0o022 != 0 {
        bail!("state directory {} is writable by group or others (mode {:o}); run chmod 700 on it", dir.display(), meta.mode() & 0o777);
    }
    Ok(())
}

pub(crate) fn ensure_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir).with_context(|| format!("cannot create state directory {}", dir.display()))?;
    #[cfg(unix)]
    check_dir_owner_and_mode(dir)?;
    Ok(())
}

/// Loads the signing key, creating it on first use.
pub fn load_or_create_signer() -> Result<Signer> {
    let dir = state_dir()?;
    ensure_dir(&dir)?;
    load_or_create_in(&dir)
}

/// Loads an existing key from `dir` without creating one. Used by tests with a fixed key.
#[cfg(test)]
pub fn load_signer_from(dir: &Path) -> Result<Signer> {
    read_secret(&dir.join(SECRET_FILE))?.ok_or_else(|| anyhow::anyhow!("no signing key in {}", dir.display()))
}

fn load_or_create_in(dir: &Path) -> Result<Signer> {
    let secret_path = dir.join(SECRET_FILE);
    let signer = match read_secret(&secret_path)? {
        Some(signer) => signer,
        None => create_secret(dir, &secret_path)?,
    };
    write_public_key(&dir.join(PUBLIC_FILE), &signer)?;
    Ok(signer)
}

fn read_secret(path: &Path) -> Result<Option<Signer>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot inspect {}", path.display())),
    };
    if !meta.file_type().is_file() {
        bail!("signing key {} must be a regular file", path.display());
    }
    #[cfg(unix)]
    {
        let mode = meta.mode() & 0o777;
        if mode & 0o077 != 0 {
            bail!(
                "signing key {} is accessible to other users (mode {mode:o}); run chmod 600 on it or replace the key",
                path.display()
            );
        }
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW);
    let text = {
        use std::io::Read;
        let mut file = options.open(path).with_context(|| format!("cannot open signing key {}", path.display()))?;
        let mut text = String::new();
        file.read_to_string(&mut text).with_context(|| format!("cannot read signing key {}", path.display()))?;
        text
    };
    let hex = text.strip_suffix('\n').unwrap_or(&text);
    // Error text deliberately omits the file's content.
    let bytes = from_hex(hex, 32).with_context(|| format!("signing key {} is malformed", path.display()))?;
    let secret: [u8; 32] = bytes.try_into().map_err(|_| anyhow::anyhow!("signing key has the wrong length"))?;
    Ok(Some(Signer::from_secret(secret)))
}

/// Atomic and race-safe: the secret is written to a private temporary file, then hard-linked
/// into place. `link` fails if the final name exists, so two processes that start at the
/// same moment end up using the same key (the loser reads the winner's).
fn create_secret(dir: &Path, final_path: &Path) -> Result<Signer> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(|error| anyhow::anyhow!("operating system random source failed: {error}"))?;
    let temp = dir.join(format!(".signing-key.{}.{}.tmp", std::process::id(), random_id_hex()?));
    let write = || -> Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut file = options.open(&temp).with_context(|| format!("cannot create {}", temp.display()))?;
        file.write_all(format!("{}\n", to_hex(&secret)).as_bytes())?;
        file.sync_all()?;
        Ok(())
    };
    let outcome = write().and_then(|()| match fs::hard_link(&temp, final_path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error).with_context(|| format!("cannot install signing key at {}", final_path.display())),
    });
    let _ = fs::remove_file(&temp);
    if outcome? {
        Ok(Signer::from_secret(secret))
    } else {
        read_secret(final_path)?.ok_or_else(|| anyhow::anyhow!("signing key disappeared during creation"))
    }
}

fn write_public_key(path: &Path, signer: &Signer) -> Result<()> {
    let text = public_key_text(&signer.public_key());
    if fs::read_to_string(path).map(|existing| existing == text).unwrap_or(false) {
        return Ok(());
    }
    // A name of its own for every call: threads of one process share a pid, and a shared temp
    // file let one thread rename it away under the other.
    let temp = path.with_extension(format!("tmp.{}.{}", std::process::id(), random_id_hex()?));
    let write = || -> Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .with_context(|| format!("cannot create {}", temp.display()))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(())
    };
    let outcome = write().and_then(|()| fs::rename(&temp, path).with_context(|| format!("cannot install public key {}", path.display())));
    if outcome.is_err() {
        let _ = fs::remove_file(&temp);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256 vectors from FIPS 180-4: the replacement for the old hand-written test.
    #[test]
    fn sha256_known_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// RFC 8032 section 7.1, test 1 (empty message).
    #[test]
    fn rfc8032_test_vector_1() {
        let secret: [u8; 32] = from_hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60", 32)
            .unwrap()
            .try_into()
            .unwrap();
        let signer = Signer::from_secret(secret);
        assert_eq!(
            to_hex(signer.public_key().as_bytes()),
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        );
        assert_eq!(
            signer.sign_hex(b""),
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        );
    }

    #[test]
    fn state_dir_override_must_be_absolute_and_outside_a_checkout() {
        assert!(check_override(Path::new("relative/state")).is_err());
        assert!(check_override(Path::new("/tmp/../etc/yana")).is_err());
        let cwd = std::env::current_dir().unwrap();
        assert!(check_override(&cwd.join("state")).is_err(), "under the current directory");
        let checkout = tempfile::tempdir().unwrap();
        fs::create_dir(checkout.path().join(".git")).unwrap();
        assert!(check_override(&checkout.path().join("keys")).is_err(), "inside a git checkout");
        let plain = tempfile::tempdir().unwrap();
        assert!(check_override(&plain.path().join("keys")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_ancestor_cannot_place_the_state_dir_inside_a_checkout() {
        let checkout = tempfile::tempdir().unwrap();
        fs::create_dir(checkout.path().join(".git")).unwrap();
        fs::create_dir(checkout.path().join("sub")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = outside.path().join("link");
        std::os::unix::fs::symlink(checkout.path().join("sub"), &link).unwrap();
        assert!(check_override(&link.join("state")).is_err(), "link into a git checkout");
        assert!(check_override(&link).is_err(), "the link itself");

        let cwd = std::env::current_dir().unwrap();
        let into_cwd = outside.path().join("cwdlink");
        std::os::unix::fs::symlink(&cwd, &into_cwd).unwrap();
        assert!(check_override(&into_cwd.join("state")).is_err(), "link into the current directory");

        let plain = tempfile::tempdir().unwrap();
        let ok_link = outside.path().join("oklink");
        std::os::unix::fs::symlink(plain.path(), &ok_link).unwrap();
        let resolved = check_override(&ok_link.join("keys")).unwrap();
        assert_eq!(resolved, fs::canonicalize(plain.path()).unwrap().join("keys"), "the resolved path is returned");
    }

    #[cfg(unix)]
    #[test]
    fn state_dir_must_not_be_writable_by_group_or_others() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("state");
        ensure_dir(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        for bad in [0o770, 0o707, 0o777] {
            fs::set_permissions(&dir, fs::Permissions::from_mode(bad)).unwrap();
            assert!(ensure_dir(&dir).is_err(), "accepted mode {bad:o}");
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(ensure_dir(&dir).is_ok(), "group read/execute is fine");
    }

    /// Threads of one process share a process id, so a temp file named after the pid alone is
    /// shared too: one thread renamed it away and the other's rename failed with ENOENT.
    #[test]
    fn concurrent_first_use_in_one_process_installs_the_keys_without_error() {
        for round in 0..40 {
            let base = tempfile::tempdir().unwrap();
            let dir = base.path().join(format!("state-{round}"));
            ensure_dir(&dir).unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let (dir, barrier) = (dir.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        load_or_create_in(&dir).map(|s| to_hex(s.public_key().as_bytes()))
                    })
                })
                .collect();
            let keys: Vec<String> = handles.into_iter().map(|h| h.join().unwrap().expect("first use must not fail")).collect();
            assert!(keys.windows(2).all(|w| w[0] == w[1]), "every thread must end up with the same key");
            let leftovers: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
                .collect();
            assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
        }
    }

    #[test]
    fn hex_decoder_is_strict() {
        assert!(from_hex("00ff", 2).is_ok());
        assert!(from_hex("00FF", 2).is_err(), "uppercase is refused");
        assert!(from_hex("00f", 2).is_err());
        assert!(from_hex("00fg", 2).is_err());
    }

    #[test]
    fn key_id_is_sha256_of_the_raw_public_key() {
        let signer = Signer::from_secret([7u8; 32]);
        assert_eq!(signer.key_id(), sha256_hex(signer.public_key().as_bytes()));
        assert_eq!(signer.key_id().len(), 64);
    }

    #[test]
    fn canonical_bytes_are_pinned() {
        let bytes = Canonical::new("DOMAIN v1")
            .text("a", "x y\nz")
            .optional("b", None)
            .optional("c", Some(""))
            .text("n", "42")
            .finish();
        assert_eq!(bytes, b"DOMAIN v1\na:5:x y\nz\nb:-\nc:0:\nn:2:42\n".to_vec());
    }

    #[test]
    fn canonical_encoding_cannot_be_confused_across_field_boundaries() {
        let one = Canonical::new("D").text("a", "x").text("b", "y").finish();
        let two = Canonical::new("D").text("a", "x\nb:1:y").finish();
        assert_ne!(one, two);
    }

    #[test]
    fn argv_canonical_form_distinguishes_spaces_from_separate_args() {
        let joined = canonical_argv(&["a b".to_string()]);
        let split = canonical_argv(&["a".to_string(), "b".to_string()]);
        assert_ne!(joined, split);
        assert_eq!(canonical_argv(&["a".to_string()]), [&1u64.to_be_bytes()[..], b"a"].concat());
    }

    #[test]
    fn random_ids_are_128_bit_hex_and_differ() {
        let a = random_id_hex().unwrap();
        let b = random_id_hex().unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn sign_verify_round_trip_wrong_key_and_tamper() {
        let signer = Signer::from_secret([1u8; 32]);
        let other = Signer::from_secret([2u8; 32]);
        let signature = signer.sign_hex(b"message");
        assert!(verify_hex(&signer.public_key(), b"message", &signature).is_ok());
        assert!(verify_hex(&signer.public_key(), b"messagE", &signature).is_err());
        assert!(verify_hex(&other.public_key(), b"message", &signature).is_err());
        assert!(verify_hex(&signer.public_key(), b"message", &signature.to_uppercase()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn key_is_created_once_with_private_mode_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join(SECRET_FILE);
        let first = create_secret(dir.path(), &secret_path).unwrap();
        let mode = fs::metadata(&secret_path).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let second = read_secret(&secret_path).unwrap().unwrap();
        assert_eq!(first.key_id(), second.key_id());
        // A racing creator ends up with the existing key, not a new one.
        let raced = create_secret(dir.path(), &secret_path).unwrap();
        assert_eq!(raced.key_id(), first.key_id());
        // No temporary files are left behind.
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_key_readable_by_others_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join(SECRET_FILE);
        create_secret(dir.path(), &secret_path).unwrap();
        fs::set_permissions(&secret_path, fs::Permissions::from_mode(0o644)).unwrap();
        let error = read_secret(&secret_path).unwrap_err().to_string();
        assert!(error.contains("accessible to other users"), "{error}");
    }

    #[test]
    fn the_secret_never_appears_in_debug_or_errors() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join(SECRET_FILE);
        let signer = create_secret(dir.path(), &secret_path).unwrap();
        let secret_hex = fs::read_to_string(&secret_path).unwrap().trim().to_string();
        assert!(!format!("{signer:?}").contains(&secret_hex));
        fs::write(&secret_path, format!("{}zz\n", &secret_hex[..62])).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&secret_path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let error = format!("{:#}", read_secret(&secret_path).unwrap_err());
        assert!(!error.contains(&secret_hex[..62]), "{error}");
    }

    #[test]
    fn public_key_file_format_is_strict() {
        let dir = tempfile::tempdir().unwrap();
        let signer = Signer::from_secret([3u8; 32]);
        let path = dir.path().join("k.pub");
        fs::write(&path, public_key_text(&signer.public_key())).unwrap();
        assert_eq!(read_public_key_file(&path).unwrap().as_bytes(), signer.public_key().as_bytes());
        let text = public_key_text(&signer.public_key());
        for bad in [text.trim_end().to_string(), format!("{text}\n"), text.to_uppercase(), format!(" {text}")] {
            fs::write(&path, &bad).unwrap();
            assert!(read_public_key_file(&path).is_err(), "accepted {bad:?}");
        }
    }
}
