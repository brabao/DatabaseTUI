//! Host keys in OpenSSH `known_hosts` files: looking a server's key up
//! ([`check`]), the algorithms already known for a host
//! ([`known_algorithms`]) and recording a new key ([`append`]).
//!
//! Lines match by pattern (`*`, `?`, `!` and comma lists, compared without
//! regard to case) or by HMAC-SHA1 hash (`|1|salt|hash`). `@revoked` lines
//! revoke a key; `@cert-authority` lines are ignored, since host
//! certificates are never negotiated. A line that cannot be parsed is
//! skipped and never spoils the rest of the file. A key that parses but is
//! not one we negotiate (DSA, FIDO `sk-*`, unknown types) still counts as a
//! known key of the host: another key for that host is a change.
//!
//! The file I/O is synchronous: call these functions off the UI thread.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use russh::keys::{Algorithm, HashAlg, PublicKey};

use super::config::ResolvedHost;

/// What `known_hosts` says about a server's host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyStatus {
    /// A line for the name has this very key.
    Trusted,
    /// No line matches the name.
    Unknown,
    /// Lines match the name, but only with other keys (of any algorithm).
    Changed {
        /// The file of the first such line.
        file: PathBuf,
        /// That line, 1-based.
        line: usize,
        /// The SHA-256 fingerprints of the keys known for the name.
        known: Vec<String>,
    },
    /// A `@revoked` line for the name has this key. Wins over `Trusted`.
    Revoked {
        /// The file of the `@revoked` line.
        file: PathBuf,
        /// That line, 1-based.
        line: usize,
    },
}

/// The name a host's keys are filed under, as OpenSSH does it: the
/// `HostKeyAlias` as written, else the host name, in the `[host]:port`
/// form when the port is not 22.
pub fn lookup_name(r: &ResolvedHost) -> String {
    match &r.host_key_alias {
        Some(alias) => alias.clone(),
        None if r.port == 22 => r.hostname.clone(),
        None => format!("[{}]:{}", r.hostname, r.port),
    }
}

/// Looks `key` up for `name` (see [`lookup_name`]) in `files`, in order.
/// Missing or unreadable files count as empty. Reads the files.
pub fn check(files: &[PathBuf], name: &str, key: &PublicKey) -> HostKeyStatus {
    let name = name.to_ascii_lowercase();
    let mut trusted = false;
    let mut first_other: Option<(PathBuf, usize)> = None;
    let mut known: Vec<String> = Vec::new();
    for file in files {
        for entry in entries(file) {
            if !host_matches(&entry.hosts, &name) {
                continue;
            }
            let same = entry.key.key_data() == key.key_data();
            match (entry.revoked, same) {
                (true, true) => {
                    return HostKeyStatus::Revoked {
                        file: file.clone(),
                        line: entry.line,
                    }
                }
                (true, false) => {}
                (false, true) => trusted = true,
                (false, false) => {
                    first_other.get_or_insert_with(|| (file.clone(), entry.line));
                    let fp = fingerprint(&entry.key);
                    if !known.contains(&fp) {
                        known.push(fp);
                    }
                }
            }
        }
    }
    match first_other {
        _ if trusted => HostKeyStatus::Trusted,
        Some((file, line)) => HostKeyStatus::Changed { file, line, known },
        None => HostKeyStatus::Unknown,
    }
}

/// The algorithms of the keys `files` hold for `name`, in file order,
/// without repeats; revoked keys and key types we do not negotiate are left
/// out. The handshake prefers these
/// (like OpenSSH) so that a host known by one key type is not asked for
/// another. Reads the files.
pub fn known_algorithms(files: &[PathBuf], name: &str) -> Vec<Algorithm> {
    let name = name.to_ascii_lowercase();
    let mut algorithms: Vec<Algorithm> = Vec::new();
    for file in files {
        for entry in entries(file) {
            let algorithm = entry.key.algorithm();
            if entry.revoked || !negotiated(&algorithm) || !host_matches(&entry.hosts, &name) {
                continue;
            }
            if !algorithms.contains(&algorithm) {
                algorithms.push(algorithm);
            }
        }
    }
    algorithms
}

/// Records `key` for `name` at the end of `file`, with the name hashed
/// (`|1|salt|hash`) when `hashed`. Creates the directory (`0700`) and the
/// file (`0600`) when missing. The line goes in a single `O_APPEND` write,
/// after a `\n` when the file does not end with one. A name that would not
/// read back as itself (empty, with whitespace, control characters or
/// pattern characters, or looking like a comment, marker or hash) is
/// refused with [`io::ErrorKind::InvalidInput`].
pub fn append(file: &Path, name: &str, key: &PublicKey, hashed: bool) -> io::Result<()> {
    let unsafe_name = name.is_empty()
        || name.starts_with(['#', '@', '!', '|'])
        || name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, ',' | '*' | '?'));
    if unsafe_name {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a host name for known_hosts: {name:?}"),
        ));
    }
    let name = name.to_ascii_lowercase();
    let host = if hashed { hash_host(&name)? } else { name };
    // The comment the server's key may carry is not written.
    let key_text = PublicKey::new(key.key_data().clone(), "")
        .to_openssh()
        .map_err(io::Error::other)?;
    let mut line = format!("{host} {key_text}\n");

    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(file)?;
    if out.metadata()?.len() > 0 {
        out.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        out.read_exact(&mut last)?;
        if last[0] != b'\n' {
            line.insert(0, '\n');
        }
    }
    out.write_all(line.as_bytes())
}

/// The key's SHA-256 fingerprint, as OpenSSH prints it (`SHA256:…`).
pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

/// One parsed line of a `known_hosts` file.
struct Entry {
    /// 1-based.
    line: usize,
    /// A `@revoked` line.
    revoked: bool,
    /// The host field: a pattern list or a `|1|salt|hash`.
    hosts: String,
    key: PublicKey,
}

/// The parsed lines of `file`; nothing when it cannot be read.
fn entries(file: &Path) -> Vec<Entry> {
    let Ok(bytes) = fs::read(file) else {
        return Vec::new();
    };
    bytes
        .split(|b| *b == b'\n')
        .enumerate()
        .filter_map(|(i, raw)| parse_line(raw, i + 1))
        .collect()
}

/// `[@marker] hosts keytype base64 [comment]`; `None` for comments, blank
/// lines, `@cert-authority` and lines that do not parse. Works on bytes:
/// only the fields before the comment must be UTF-8, so a comment in
/// another encoding does not hide the line.
fn parse_line(raw: &[u8], line: usize) -> Option<Entry> {
    let mut fields = raw
        .split(u8::is_ascii_whitespace)
        .filter(|f| !f.is_empty())
        .map(std::str::from_utf8);
    let mut hosts = fields.next()?.ok()?;
    if hosts.starts_with('#') {
        return None;
    }
    let mut revoked = false;
    if let Some(marker) = hosts.strip_prefix('@') {
        if marker != "revoked" {
            // `@cert-authority` (host certificates are not used) or unknown.
            return None;
        }
        revoked = true;
        hosts = fields.next()?.ok()?;
    }
    let kind = fields.next()?.ok()?;
    let blob = fields.next()?.ok()?;
    let key = PublicKey::from_openssh(&format!("{kind} {blob}")).ok()?;
    Some(Entry {
        line,
        revoked,
        hosts: hosts.to_string(),
        key,
    })
}

/// Whether servers offer `algorithm` as a host key and we negotiate it.
fn negotiated(algorithm: &Algorithm) -> bool {
    matches!(
        algorithm,
        Algorithm::Ed25519 | Algorithm::Ecdsa { .. } | Algorithm::Rsa { .. }
    )
}

/// Whether the host field matches `name` (already lowercase). A negated
/// pattern that matches makes the whole field not match.
fn host_matches(hosts: &str, name: &str) -> bool {
    if let Some(hashed) = hosts.strip_prefix("|1|") {
        return hashed_matches(hashed, name);
    }
    let mut hit = false;
    for pattern in hosts.split(',') {
        let (negated, pattern) = match pattern.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        if glob(&pattern.to_ascii_lowercase(), name) {
            if negated {
                return false;
            }
            hit = true;
        }
    }
    hit
}

/// `salt|hash` (both Base64): the hash is HMAC-SHA1 of the name keyed by the
/// salt.
fn hashed_matches(hashed: &str, name: &str) -> bool {
    let Some((salt, hash)) = hashed.split_once('|') else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (STANDARD.decode(salt), STANDARD.decode(hash)) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    hmac::verify(&key, name.as_bytes(), &hash).is_ok()
}

/// `|1|salt|hash` for `name`, with a fresh 20-byte salt (as OpenSSH).
fn hash_host(name: &str) -> io::Result<String> {
    let mut salt = [0u8; 20];
    SystemRandom::new()
        .fill(&mut salt)
        .map_err(|_| io::Error::other("no random source for the known_hosts salt"))?;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    let hash = hmac::sign(&key, name.as_bytes());
    Ok(format!(
        "|1|{}|{}",
        STANDARD.encode(salt),
        STANDARD.encode(hash.as_ref())
    ))
}

/// OpenSSH wildcards: `*` is any run of characters, `?` exactly one.
fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    // The last `*` seen and the text position it was tried at.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use super::*;
    use crate::ssh::config::{self, Overrides};
    use crate::ssh::SshEnv;

    const ED_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMD5k+o0oeaSUVIb58gTHNJG0zKO0DofTjA0d1YKPUny";
    const ED_A_FP: &str = "SHA256:iuBPvHlePms6BKk9nlk/RW6WgqNmgd9aj37BcmYVB3o";
    const ED_B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKu4nFx4P+89hV3o9ahGAJkeLWeQeWCxsMsByZiPrYoF";
    const ECDSA: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBJrv/jQQQQ7Gn2kpu0upqDwC3+VzwUPF1XgcIH28+4Lm5qxxyid/6IN1lU050IPIUvcILzW0iL1rmVH3uGh0nVw=";
    const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCUtz1ORorg+jCsGBg1kYcODCGj5z59WWGDyS5yzh5GPLZ9rr4CD0UQf1LN6G2mP1X67gMk1kWSE+J/bzCqMbbxFzNLUCmaUzba4D+Rm3XnBOdPrGr5zRjulDIAn9peFjnhlKlw6ScTKbRkAHoI0mRFRHvZbn9uRu2vXpiIi7uQI4oVTEiNXihU1Uq/m65PbU7Y3yglj8DnkqDjqZO3tpHmvWvPBIgY42n9izw2oNPgsSN9jFsbP1csD1AUCN8TVNAP4+ASJtrw4ZUDyCeTZTwZpe1Z1701bSE6+Zrs4+YTHo/POK2C35zDPYyxmK+2+M6yS7vD6QEXe1eoDJHP+jNF";
    const RSA_FP: &str = "SHA256:4UEYhNjbv/V7lmNy2565HP+M5p2GgtMhW2ydcOFsTlk";
    const DSS: &str = "ssh-dss AAAAB3NzaC1kc3MAAACBAP8v9UTUX9YrMF/3AbHKz7JeEDV0f9yUk+mEUp+lg0+lqX4czbvmOsQDGm3H/FPYTRABZK+KODAiQbdoqqpDg+AoX3y8Wf876X8wpNxFmjMEhWtRwQr8vytYmE1VCJy/cW2kProSIowU5ulWdQ08sQpOSOfLQ+piY705LO7XJjFtAAAAFQCtT3cfI7hihQJuk2CL/fV+Oifv6QAAAIA1dyPPsG3SpvU4Fh79XUVJ49tzDuS05trRIYv2uKKL1zne8xWV4Q3HpPKtowQGccYXGZK1fajYS3RoNJiYmI4StTyorzahCwGTU3UleRs8CacW4MqBpSgM7VWYCjLBUmnok4NFOI7P6wTyQ7Hl3KCg8SBRpktNd6ZrE7F6umlfGwAAAIBSGc4EXNNSR1vhlce5mNxuq53IZ28WVaCBj4IVMAa7U2sG7tYgnEmJ3MY/Fns6Tq4ppAS0/8KGxgO+oHZUAbh6O90Qj8BJ2I0EK0Jlu9LQmOdPUnJkjOs6JF30lns+8LxcgwiKaInJ+3WCim8vc1dSk+bmf4Liocr4bCUII7+ynw==";
    const DSS_FP: &str = "SHA256:mg8xg3IQDA/kZgvSBYAzmrOj71AjrbRtDe1fi655O04";
    /// `[bastion.example]:2200` hashed by an independent HMAC-SHA1 (salt
    /// bytes 1..=20), as OpenSSH writes it.
    const HASHED_BASTION: &str = "|1|AQIDBAUGBwgJCgsMDQ4PEBESExQ=|Yk/R3q5BhKByVWrLRzP21KZ/Ut4=";

    fn key(text: &str) -> PublicKey {
        PublicKey::from_openssh(text).unwrap()
    }

    fn write(dir: &TempDir, name: &str, text: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn lookup_name_uses_alias_or_bracketed_port() {
        let dir = TempDir::new().unwrap();
        let env = SshEnv::isolated(dir.path());
        let mut r = config::resolve("DB.example", &Overrides::default(), &env).unwrap();
        r.hostname = "db.example".to_string();
        assert_eq!(lookup_name(&r), "db.example");
        r.port = 2222;
        assert_eq!(lookup_name(&r), "[db.example]:2222");
        // OpenSSH files keys under the alias as written, port or not.
        r.host_key_alias = Some("db-prod".to_string());
        assert_eq!(lookup_name(&r), "db-prod");
    }

    #[test]
    fn plain_hashed_and_port() {
        let dir = TempDir::new().unwrap();
        let file = write(
            &dir,
            "known_hosts",
            &format!("h {ED_A}\n[h]:2222 {ECDSA}\n{HASHED_BASTION} {RSA}\n"),
        );
        append(&file, "Hashed.Example", &key(ED_B), true).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let last = text.lines().last().unwrap();
        assert!(last.starts_with("|1|"), "{last}");
        assert!(!text.to_lowercase().contains("hashed.example"), "{text}");
        let files = [file];

        assert_eq!(check(&files, "h", &key(ED_A)), HostKeyStatus::Trusted);
        assert_eq!(check(&files, "H", &key(ED_A)), HostKeyStatus::Trusted);
        assert_eq!(
            check(&files, "hashed.example", &key(ED_B)),
            HostKeyStatus::Trusted
        );
        assert_eq!(
            check(&files, "[h]:2222", &key(ECDSA)),
            HostKeyStatus::Trusted
        );
        assert_eq!(
            check(&files, "[bastion.example]:2200", &key(RSA)),
            HostKeyStatus::Trusted
        );
        // `h` on port 22 does not match the `[h]:2222` line.
        assert_eq!(known_algorithms(&files, "h"), vec![Algorithm::Ed25519]);
        assert_eq!(
            check(&files, "h", &key(ECDSA)),
            HostKeyStatus::Changed {
                file: files[0].clone(),
                line: 1,
                known: vec![ED_A_FP.to_string()],
            }
        );
        assert_eq!(check(&files, "[h]:22", &key(ED_A)), HostKeyStatus::Unknown);
        assert_eq!(check(&files, "other", &key(ED_A)), HostKeyStatus::Unknown);
        assert_eq!(
            check(&files, "bastion.example", &key(RSA)),
            HostKeyStatus::Unknown
        );
    }

    #[test]
    fn patterns_negation() {
        let dir = TempDir::new().unwrap();
        let files = [write(
            &dir,
            "known_hosts",
            &format!("*.corp,!evil.corp {ED_A}\ndb?.lan {ED_B}\n"),
        )];
        assert_eq!(check(&files, "db.corp", &key(ED_A)), HostKeyStatus::Trusted);
        assert_eq!(check(&files, "DB.Corp", &key(ED_A)), HostKeyStatus::Trusted);
        assert_eq!(
            check(&files, "evil.corp", &key(ED_A)),
            HostKeyStatus::Unknown
        );
        assert_eq!(check(&files, "corp", &key(ED_A)), HostKeyStatus::Unknown);
        assert_eq!(check(&files, "db1.lan", &key(ED_B)), HostKeyStatus::Trusted);
        assert_eq!(
            check(&files, "db12.lan", &key(ED_B)),
            HostKeyStatus::Unknown
        );
    }

    #[test]
    fn changed_any_algorithm() {
        let dir = TempDir::new().unwrap();
        let empty = dir.path().join("missing");
        let file = write(&dir, "known_hosts", &format!("# keys\n\nh {RSA}\n"));
        assert_eq!(
            check(&[empty, file.clone()], "h", &key(ED_A)),
            HostKeyStatus::Changed {
                file,
                line: 3,
                known: vec![RSA_FP.to_string()],
            }
        );
    }

    #[test]
    fn revoked_wins() {
        let dir = TempDir::new().unwrap();
        let user = write(&dir, "known_hosts", &format!("h {ED_A}\n"));
        let global = write(&dir, "ssh_known_hosts", &format!("@revoked * {ED_A}\n"));
        let files = [user, global.clone()];
        assert_eq!(
            check(&files, "h", &key(ED_A)),
            HostKeyStatus::Revoked {
                file: global,
                line: 1
            }
        );
        // A revoked key is not a known key of the host.
        assert_eq!(
            check(&files, "other", &key(ED_A)),
            HostKeyStatus::Revoked {
                file: files[1].clone(),
                line: 1
            }
        );
        assert_eq!(known_algorithms(&files[1..], "h"), Vec::<Algorithm>::new());
        assert_eq!(check(&files[1..], "h", &key(ED_B)), HostKeyStatus::Unknown);
    }

    #[test]
    fn bad_lines_skipped() {
        let dir = TempDir::new().unwrap();
        let truncated = &ED_B[..ED_B.len() - 10];
        let files = [write(
            &dir,
            "known_hosts",
            &format!(
                "h {truncated}\n\
                 @cert-authority h {ED_B}\n\
                 @future h {ED_B}\n\
                 h\n\
                 |1| {ED_B}\n\
                 |1|not*base64|AAAA {ED_B}\n\
                 |1|AAAA {ED_B}\n\
                 h {ED_A}\n"
            ),
        )];
        assert_eq!(check(&files, "h", &key(ED_A)), HostKeyStatus::Trusted);
        assert_eq!(known_algorithms(&files, "h"), vec![Algorithm::Ed25519]);
        // Only the good line is a known key: another key is a change of it.
        assert!(matches!(
            check(&files, "h", &key(ED_B)),
            HostKeyStatus::Changed { line: 8, .. }
        ));
    }

    #[test]
    fn unusable_keys_count_as_known() {
        let dir = TempDir::new().unwrap();
        // These parse as keys, but no server offers them as host keys.
        const SK: &str = "sk-ssh-ed25519@openssh.com AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tAAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fAAAABHNzaDo=";
        const OTHER: &str = "ssh-foo@example.com AAAAE3NzaC1mb29AZXhhbXBsZS5jb20AAAAEAQIDBA==";
        let dss = write(&dir, "dss", &format!("h {DSS}\n"));
        assert_eq!(
            check(std::slice::from_ref(&dss), "h", &key(ED_A)),
            HostKeyStatus::Changed {
                file: dss.clone(),
                line: 1,
                known: vec![DSS_FP.to_string()],
            }
        );
        assert_eq!(known_algorithms(&[dss], "h"), Vec::<Algorithm>::new());

        let mixed = [write(
            &dir,
            "mixed",
            &format!("h {SK}\nh {OTHER}\nh {ED_A}\n"),
        )];
        assert!(matches!(
            check(&mixed, "h", &key(ED_B)),
            HostKeyStatus::Changed { line: 1, ref known, .. } if known.len() == 3
        ));
        assert_eq!(check(&mixed, "h", &key(ED_A)), HostKeyStatus::Trusted);
        assert_eq!(known_algorithms(&mixed, "h"), vec![Algorithm::Ed25519]);
    }

    #[test]
    fn non_utf8_comment_kept() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("known_hosts");
        let mut bytes = format!("db.example {ED_A} admin@caf").into_bytes();
        bytes.extend_from_slice(b"\xe9\n");
        fs::write(&path, bytes).unwrap();
        let files = [path];
        assert_eq!(
            check(&files, "db.example", &key(ED_A)),
            HostKeyStatus::Trusted
        );
        assert_eq!(
            check(&files, "db.example", &key(ED_B)),
            HostKeyStatus::Changed {
                file: files[0].clone(),
                line: 1,
                known: vec![ED_A_FP.to_string()],
            }
        );
    }

    #[test]
    fn trusted_in_a_later_file() {
        let dir = TempDir::new().unwrap();
        let first = write(&dir, "known_hosts", &format!("h {ED_B}\n"));
        let second = write(&dir, "known_hosts2", &format!("h {ED_A}\n"));
        assert_eq!(
            check(&[first, second], "h", &key(ED_A)),
            HostKeyStatus::Trusted
        );
    }

    #[test]
    fn append_creates_with_modes() {
        let dir = TempDir::new().unwrap();
        let ssh_dir = dir.path().join("home").join(".ssh");
        let file = ssh_dir.join("known_hosts");
        let mut with_comment = key(ED_A);
        with_comment.set_comment("root@server");
        append(&file, "[db.example]:2222", &with_comment, false).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&ssh_dir), 0o700);
        assert_eq!(mode(&file), 0o600);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("[db.example]:2222 {ED_A}\n")
        );

        let old = write(&dir, "old_hosts", &format!("h {ED_B}"));
        append(&old, "g", &key(ECDSA), false).unwrap();
        assert_eq!(
            fs::read_to_string(&old).unwrap(),
            format!("h {ED_B}\ng {ECDSA}\n")
        );
        assert_eq!(
            check(std::slice::from_ref(&old), "g", &key(ECDSA)),
            HostKeyStatus::Trusted
        );
        assert_eq!(
            check(std::slice::from_ref(&old), "h", &key(ED_B)),
            HostKeyStatus::Trusted
        );

        for bad in [
            "",
            "bad name",
            "tab\tname",
            "new\nline",
            "#comment",
            "@revoked",
            "!neg",
            "|1|x",
            "a,b",
            "*.corp",
            "db?",
            "[db*]:2222",
        ] {
            assert_eq!(
                append(&old, bad, &key(ED_A), false).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
        }
        assert_eq!(
            fs::read_to_string(&old).unwrap(),
            format!("h {ED_B}\ng {ECDSA}\n")
        );
    }

    #[test]
    fn known_algorithms_order() {
        let dir = TempDir::new().unwrap();
        let files = [write(
            &dir,
            "known_hosts",
            &format!("h {ECDSA}\nother {RSA}\nh,g {ED_A}\nh {ED_B}\n"),
        )];
        assert_eq!(
            known_algorithms(&files, "h"),
            vec![
                Algorithm::Ecdsa {
                    curve: russh::keys::EcdsaCurve::NistP256
                },
                Algorithm::Ed25519
            ]
        );
    }

    #[test]
    fn fingerprint_is_openssh_sha256() {
        assert_eq!(fingerprint(&key(ED_A)), ED_A_FP);
        assert_eq!(fingerprint(&key(RSA)), RSA_FP);
    }

    #[test]
    fn glob_wildcards() {
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "aXXbYYc"));
        assert!(glob("a*c", "abcbc"));
        assert!(!glob("a*c", "abcb"));
        assert!(glob("?", "é"));
        assert!(!glob("a?", "a"));
        assert!(glob("[h]:22*", "[h]:2222"));
    }
}
