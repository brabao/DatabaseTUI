//! Checking a downloaded release: its `SHA256SUMS` line and the members of
//! its `.tar.gz`, with the same rules as `install.sh`.

use std::io::Read;

use super::UpdateError;

/// The files a release archive holds under `databasetui-<target>/`, the
/// binary included (see `.github/workflows/release.yml`).
const MEMBERS: [&str; 5] = [
    "databasetui",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "README.md",
    "CHANGELOG.md",
];

/// The largest binary accepted from an archive.
const MAX_BINARY: u64 = 200 * 1024 * 1024;

/// The lowercase hex SHA-256 that `sums` gives for exactly `name`: the one
/// line `<hash>  <name>` (or `<hash> *<name>`). `None` when no line, or
/// more than one, names it, or the hash is not 64 hex digits.
pub fn expected_sha256(sums: &str, name: &str) -> Option<String> {
    let mut found = None;
    let mut count = 0;
    for line in sums.lines() {
        let mut fields = line.split_whitespace();
        let (Some(hash), Some(file), None) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        if file.strip_prefix('*').unwrap_or(file) == name {
            count += 1;
            found = Some(hash.to_ascii_lowercase());
        }
    }
    let hash = found.filter(|_| count == 1)?;
    (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
}

/// The lowercase hex SHA-256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, data);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Checks that `archive` (a `.tar.gz`) holds exactly the files of a release
/// package under `prefix/` (each at most once, the binary included), only
/// regular files and directories, and returns the binary's bytes.
pub fn extract_binary(archive: &[u8], prefix: &str) -> Result<Vec<u8>, UpdateError> {
    let bad = || {
        UpdateError::new(format!(
            "the archive does not hold exactly the expected files under {prefix}/"
        ))
    };
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let entries = tar
        .entries()
        .map_err(|e| UpdateError::new(format!("cannot read the archive: {e}")))?;
    let mut seen: Vec<String> = Vec::new();
    let mut binary = None;
    for entry in entries {
        let mut entry =
            entry.map_err(|e| UpdateError::new(format!("cannot read the archive: {e}")))?;
        // The raw name as stored, so `..` and absolute paths are seen as
        // written (`path()` would normalise some of them).
        let raw = String::from_utf8(entry.path_bytes().into_owned()).map_err(|_| bad())?;
        let name = raw.strip_suffix('/').unwrap_or(&raw);
        let kind = entry.header().entry_type();
        let is_root = name == prefix;
        let member = name
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|m| MEMBERS.contains(m));
        if !(is_root || member.is_some()) || seen.iter().any(|s| s == name) {
            return Err(bad());
        }
        if is_root {
            if !kind.is_dir() {
                return Err(bad());
            }
        } else if !kind.is_file() {
            return Err(UpdateError::new(format!(
                "the archive holds something other than a regular file at {name}"
            )));
        }
        seen.push(name.to_owned());
        if member == Some("databasetui") {
            if entry.size() > MAX_BINARY {
                return Err(UpdateError::new("the binary in the archive is too large"));
            }
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut bytes)
                .map_err(|e| UpdateError::new(format!("cannot read the archive: {e}")))?;
            binary = Some(bytes);
        }
    }
    binary.ok_or_else(bad)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A test archive entry: name, content (`None`: a directory) and
    /// symlink target (`Some`: a link).
    pub(crate) type Entry<'a> = (&'a str, Option<&'a [u8]>, Option<&'a str>);

    /// A `.tar.gz` with `entries`: (name, content or `None` for a
    /// directory, symlink target when `Some` in the third field).
    pub(crate) fn tar_gz(entries: &[Entry<'_>]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (name, data, link) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o755);
            if let Some(target) = link {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, name, target).unwrap();
            } else if let Some(data) = data {
                h.set_entry_type(tar::EntryType::Regular);
                h.set_size(data.len() as u64);
                // Written raw so names `append_data` would refuse (`..`)
                // reach the reader.
                set_raw_name(&mut h, name);
                h.set_cksum();
                b.append(&h, *data).unwrap();
            } else {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_size(0);
                set_raw_name(&mut h, name);
                h.set_cksum();
                b.append(&h, &[][..]).unwrap();
            }
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn set_raw_name(h: &mut tar::Header, name: &str) {
        let field = &mut h.as_old_mut().name;
        field.fill(0);
        field[..name.len()].copy_from_slice(name.as_bytes());
    }

    /// A release archive for `target` whose binary is `bin`.
    pub(crate) fn release_archive(target: &str, bin: &[u8]) -> Vec<u8> {
        let p = format!("databasetui-{target}");
        tar_gz(&[
            (&format!("{p}/"), None, None),
            (&format!("{p}/databasetui"), Some(bin), None),
            (&format!("{p}/LICENSE-MIT"), Some(b"mit"), None),
            (&format!("{p}/LICENSE-APACHE"), Some(b"apache"), None),
            (&format!("{p}/README.md"), Some(b"readme"), None),
            (&format!("{p}/CHANGELOG.md"), Some(b"changes"), None),
        ])
    }

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn sums_line_for_exactly_the_name() {
        let sums = format!(
            "{HASH}  databasetui-x.tar.gz\n{}  install.sh\n",
            "f".repeat(64)
        );
        assert_eq!(
            expected_sha256(&sums, "databasetui-x.tar.gz").as_deref(),
            Some(HASH)
        );
        // Binary mode, upper case.
        let sums = format!("{} *databasetui-x.tar.gz\n", HASH.to_uppercase());
        assert_eq!(
            expected_sha256(&sums, "databasetui-x.tar.gz").as_deref(),
            Some(HASH)
        );
        // Similar names do not count.
        let sums = format!("{HASH}  databasetui-x.tar.gz.old\n");
        assert_eq!(expected_sha256(&sums, "databasetui-x.tar.gz"), None);
        // Two lines for the name are refused.
        let sums = format!("{HASH}  a\n{HASH}  a\n");
        assert_eq!(expected_sha256(&sums, "a"), None);
        // Not a hash.
        assert_eq!(expected_sha256("abc  a\n", "a"), None);
        assert_eq!(
            expected_sha256(&format!("{}  a\n", "g".repeat(64)), "a"),
            None
        );
    }

    #[test]
    fn sha256_of_known_input() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn extracts_the_binary_of_a_release_archive() {
        let a = release_archive("t", b"BIN");
        assert_eq!(extract_binary(&a, "databasetui-t").unwrap(), b"BIN");
        // Another target's prefix is refused.
        assert!(extract_binary(&a, "databasetui-u").is_err());
    }

    #[test]
    fn refuses_extra_duplicate_linked_or_missing_members() {
        let p = "databasetui-t";
        let extra = tar_gz(&[
            ("databasetui-t/databasetui", Some(b"x"), None),
            ("databasetui-t/evil", Some(b"x"), None),
        ]);
        assert!(extract_binary(&extra, p).is_err());
        let dotdot = tar_gz(&[
            ("databasetui-t/databasetui", Some(b"x"), None),
            ("databasetui-t/../databasetui", Some(b"x"), None),
        ]);
        assert!(extract_binary(&dotdot, p).is_err());
        let twice = tar_gz(&[
            ("databasetui-t/databasetui", Some(b"x"), None),
            ("databasetui-t/databasetui", Some(b"y"), None),
        ]);
        assert!(extract_binary(&twice, p).is_err());
        let link = tar_gz(&[("databasetui-t/databasetui", None, Some("/bin/sh"))]);
        assert!(extract_binary(&link, p).is_err());
        let missing = tar_gz(&[("databasetui-t/README.md", Some(b"x"), None)]);
        assert!(extract_binary(&missing, p).is_err());
        assert!(extract_binary(b"not a gzip", p).is_err());
    }
}
