//! Parsing of pasted `mongodb://` and `mongodb+srv://` URIs, and the pieces of
//! a saved connection that go back into the string the driver reads.
//!
//! The module is pure: it reads text and does no I/O. Credentials never leave
//! [`ParsedUri`] as plain strings: the password is a [`Secret`], and
//! [`connection_string`] has no room for a user or a password.

use std::ops::Range;

use crate::config::connections::{MongoParams, TlsMode};
use crate::i18n::{trf, Msg};
use crate::secrets::Secret;

/// A pasted `mongodb://` or `mongodb+srv://` URI, split into the form's fields.
#[derive(Debug)]
pub struct ParsedUri {
    /// Whether the scheme was `mongodb+srv`.
    pub srv: bool,
    /// The first host (IPv6 literals without brackets).
    pub host: String,
    /// The first host's port, if the URI gave one (never with `srv`).
    pub port: Option<u16>,
    /// Hosts after the first one, dropped (the driver discovers them from the first).
    pub other_hosts: usize,
    /// Percent-decoded; empty without credentials.
    pub user: String,
    /// Percent-decoded; never written to `connections.toml`.
    pub password: Option<Secret>,
    /// The default database of the path, percent-decoded.
    pub database: Option<String>,
    /// The `authSource` option.
    pub auth_source: Option<String>,
    /// The `replicaSet` option.
    pub replica_set: Option<String>,
    /// `None` when the URI says nothing about TLS.
    pub tls: Option<TlsMode>,
    /// The `tlsCAFile` option, percent-decoded.
    pub tls_ca: Option<String>,
    /// The other options, in their order, as `k=v&k=v`.
    pub options: String,
}

impl Clone for ParsedUri {
    fn clone(&self) -> Self {
        ParsedUri {
            srv: self.srv,
            host: self.host.clone(),
            port: self.port,
            other_hosts: self.other_hosts,
            user: self.user.clone(),
            password: self
                .password
                .as_ref()
                .map(|s| Secret::new(s.expose().to_owned())),
            database: self.database.clone(),
            auth_source: self.auth_source.clone(),
            replica_set: self.replica_set.clone(),
            tls: self.tls,
            tls_ca: self.tls_ca.clone(),
            options: self.options.clone(),
        }
    }
}

impl PartialEq for ParsedUri {
    fn eq(&self, other: &Self) -> bool {
        self.srv == other.srv
            && self.host == other.host
            && self.port == other.port
            && self.other_hosts == other.other_hosts
            && self.user == other.user
            && self.password.as_ref().map(Secret::expose)
                == other.password.as_ref().map(Secret::expose)
            && self.database == other.database
            && self.auth_source == other.auth_source
            && self.replica_set == other.replica_set
            && self.tls == other.tls
            && self.tls_ca == other.tls_ca
            && self.options == other.options
    }
}

impl Eq for ParsedUri {}

/// Why a pasted URI or a typed options string was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UriError {
    /// The scheme is not `mongodb://` or `mongodb+srv://`.
    NotMongo,
    /// There is no host.
    NoHost,
    /// The port is not a number from 1 to 65535.
    BadPort,
    /// A `%` escape is malformed or does not decode to UTF-8.
    BadEncoding,
    /// An option that holds a secret (its name as written).
    Secret(String),
    /// An authentication mechanism other than SCRAM (its name as written).
    Mechanism(String),
    /// An `@` in the path or the options: a `/`, `?` or `@` left unencoded in the user
    /// or password would otherwise turn part of the password into the host or the
    /// database.
    Unencoded,
    /// A `mongodb+srv://` URI with a port: SRV records give the ports.
    SrvPort,
}

impl UriError {
    /// The error as a localized sentence.
    pub fn message(&self) -> String {
        match self {
            UriError::NotMongo => crate::i18n::tr(Msg::FormUriInvalid).to_string(),
            UriError::NoHost => crate::i18n::tr(Msg::FormUriNoHost).to_string(),
            UriError::BadPort => crate::i18n::tr(Msg::FormUriBadPort).to_string(),
            UriError::BadEncoding => crate::i18n::tr(Msg::FormUriEncoding).to_string(),
            UriError::Secret(name) => trf(Msg::FormUriSecret, &[("name", name)]),
            UriError::Mechanism(name) => trf(Msg::FormUriMechanism, &[("name", name)]),
            UriError::Unencoded => crate::i18n::tr(Msg::FormUriUnencoded).to_string(),
            UriError::SrvPort => crate::i18n::tr(Msg::FormUriSrvPort).to_string(),
        }
    }
}

/// Options that hold a secret and are refused (compared without case), besides every
/// option with `password` in its name (see [`is_secret_option`]).
const SECRET_OPTIONS: [&str; 4] = [
    "authmechanismproperties",
    "tlscertificatekeyfile",
    // The legacy names of `tlsCertificateKeyFile`.
    "sslclientcertificatekeyfile",
    "sslpemkeyfile",
];

/// Whether option `name` holds a secret (compared without case): one of
/// [`SECRET_OPTIONS`], or any name with `password` in it, which covers `password`,
/// `proxyPassword`, `tlsCertificateKeyFilePassword` and its legacy names
/// (`sslClientCertificateKeyPassword`, `sslPEMKeyPassword`). No option that holds no
/// secret has `password` in its name.
fn is_secret_option(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SECRET_OPTIONS.contains(&lower.as_str()) || lower.contains("password")
}

/// Options that set a proxy (compared without case).
const PROXY_OPTIONS: [&str; 3] = ["proxyhost", "proxyport", "proxyusername"];

/// Percent-decodes `s` (`+` stays a plus sign).
fn decode(s: &str) -> Result<String, UriError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).ok_or(UriError::BadEncoding)?;
            let hex = std::str::from_utf8(hex).map_err(|_| UriError::BadEncoding)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(UriError::BadEncoding);
            }
            out.push(u8::from_str_radix(hex, 16).map_err(|_| UriError::BadEncoding)?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| UriError::BadEncoding)
}

/// Percent-encodes everything but the unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `k=v` pairs of an options string; empty pairs are skipped and a pair
/// without `=` has an empty value.
fn pairs(options: &str) -> impl Iterator<Item = (&str, &str)> {
    options
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').unwrap_or((p, "")))
}

/// Applies the secret and mechanism rules to one option.
fn check_pair(name: &str, value: &str) -> Result<(), UriError> {
    if is_secret_option(name) {
        return Err(UriError::Secret(name.to_string()));
    }
    let lower = name.to_ascii_lowercase();
    if lower == "authmechanism" {
        let mech = decode(value)?;
        if mech != "SCRAM-SHA-1" && mech != "SCRAM-SHA-256" {
            return Err(UriError::Mechanism(mech));
        }
    }
    Ok(())
}

/// Parses a host with an optional port: `h`, `h:27017`, `[::1]`, `[::1]:27017`.
fn parse_host(s: &str) -> Result<(String, Option<u16>), UriError> {
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or(UriError::NoHost)?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':').ok_or(UriError::BadPort)?),
        };
        (host, port)
    } else {
        match s.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        }
    };
    if host.is_empty() {
        return Err(UriError::NoHost);
    }
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 => Some(n),
            _ => return Err(UriError::BadPort),
        },
    };
    Ok((decode(host)?, port))
}

/// Reads a `true` / `false` option value (without case).
fn flag(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parses a pasted URI into the form's fields.
pub fn parse(uri: &str) -> Result<ParsedUri, UriError> {
    let lower = uri.to_ascii_lowercase();
    let (srv, rest) = if lower.starts_with("mongodb+srv://") {
        (true, &uri["mongodb+srv://".len()..])
    } else if lower.starts_with("mongodb://") {
        (false, &uri["mongodb://".len()..])
    } else {
        return Err(UriError::NotMongo);
    };
    let (front, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = front.split_once('/').unwrap_or((front, ""));
    // The `@` that ends the user info comes before the first `/` or `?`. One after them
    // means a `/` or `?` left unencoded in the user or password, which would turn part
    // of the password into the host or the database.
    if path.contains('@') || query.contains('@') {
        return Err(UriError::Unencoded);
    }
    let (userinfo, hosts) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    let (user, password) = match userinfo {
        None => (String::new(), None),
        Some(u) => match u.split_once(':') {
            Some((name, pass)) => {
                let pass = decode(pass)?;
                (decode(name)?, (!pass.is_empty()).then(|| Secret::new(pass)))
            }
            None => (decode(u)?, None),
        },
    };
    let mut host_list = hosts.split(',');
    let first = host_list.next().unwrap_or("");
    let other_hosts = host_list.count();
    let (host, port) = parse_host(first)?;
    if srv && port.is_some() {
        return Err(UriError::SrvPort);
    }
    let database = decode(path)?;
    let database = (!database.is_empty()).then_some(database);

    let mut auth_source = None;
    let mut replica_set = None;
    let mut tls_flag = None;
    let mut insecure = false;
    let mut tls_ca = None;
    let mut kept: Vec<&str> = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        check_pair(name, value)?;
        match name.to_ascii_lowercase().as_str() {
            "authsource" => auth_source = Some(decode(value)?),
            "replicaset" => replica_set = Some(decode(value)?),
            "tls" | "ssl" => tls_flag = flag(value),
            "tlsinsecure" | "tlsallowinvalidcertificates" | "tlsallowinvalidhostnames" => {
                insecure |= flag(value) == Some(true);
            }
            "tlscafile" => tls_ca = Some(decode(value)?),
            _ => kept.push(pair),
        }
    }
    let tls = match tls_flag {
        Some(false) => Some(TlsMode::Disable),
        _ if insecure => Some(TlsMode::Require),
        Some(true) => Some(TlsMode::VerifyFull),
        None => None,
    };
    Ok(ParsedUri {
        srv,
        host,
        port,
        other_hosts,
        user,
        password,
        database,
        auth_source,
        replica_set,
        tls,
        tls_ca,
        options: kept.join("&"),
    })
}

/// `uri` as the form shows it, with each character of a secret as `•`: the password of
/// the user info, and the value of every option that holds a secret anywhere after the
/// scheme (a `name=value` after a `?` or a `&`, its value running to the next `&`, so an
/// `@` in it changes nothing). It reads a URI that [`parse`] refuses, or one half typed,
/// failing closed: the password runs from the first `:` after the scheme to the LAST `@`
/// (a password with an unencoded `@`, `/` or `?` is hidden whole, at the cost of hiding
/// more than the password when an option's value holds an `@`), and the text right after
/// the scheme reads as an option too (when the text from the scheme to the first `=` has
/// `password` in it, the value after that `=` is hidden as well). [`parse`] refuses an
/// `@` after the first `/` or `?` ([`UriError::Unencoded`]), so in a URI it accepts the
/// last `@` ends the user info and exactly the password is hidden.
pub fn masked(uri: &str) -> String {
    let start = uri.find("://").map_or(0, |i| i + 3);
    let mut hidden = secret_values(uri, start);
    if let Some(at) = uri[start..].rfind('@').map(|i| start + i) {
        if let Some(colon) = uri[start..at].find(':').map(|i| start + i) {
            hidden.push(colon + 1..at);
        }
    }
    bullets(uri, &hidden)
}

/// The Mongo options field (`k=v&k=v`, the first pair without a `?` in front of it, or
/// with one) as the form shows it: the value of every option that holds a secret has each
/// character as `•`, so the field keeps its length in characters and the cursor its place.
pub fn masked_options(options: &str) -> String {
    bullets(options, &secret_values(options, 0))
}

/// The byte ranges of the values of the secret options of `text[from..]`
/// ([`is_secret_option`]): a pair starts at `from` and right after every `?` or `&`, and
/// its value runs from the first `=` to the next `&` or the end. Nothing else counts, not
/// even an `@`: a value holding one is hidden whole. A pair with no `=` yet (a name still
/// being typed) hides nothing.
fn secret_values(text: &str, from: usize) -> Vec<Range<usize>> {
    let after_separator = text[from..]
        .match_indices(['?', '&'])
        .map(|(i, _)| from + i + 1);
    std::iter::once(from)
        .chain(after_separator)
        .filter_map(|pair| {
            let end = text[pair..].find('&').map_or(text.len(), |i| pair + i);
            let (name, _) = text[pair..end].split_once('=')?;
            is_secret_option(name).then(|| pair + name.len() + 1..end)
        })
        .collect()
}

/// `text` with every character that starts inside one of the `hidden` ranges as `•`.
fn bullets(text: &str, hidden: &[Range<usize>]) -> String {
    text.char_indices()
        .map(|(i, c)| {
            if hidden.iter().any(|r| r.contains(&i)) {
                '•'
            } else {
                c
            }
        })
        .collect()
}

/// Checks a typed `options` value with the rules of [`parse`].
pub fn check_options(options: &str) -> Result<(), UriError> {
    pairs(options).try_for_each(|(name, value)| check_pair(name, value))
}

/// Whether `options` sets a proxy (`proxyHost`, `proxyPort`, `proxyUsername`).
pub fn has_proxy(options: &str) -> bool {
    pairs(options).any(|(name, _)| PROXY_OPTIONS.contains(&name.to_ascii_lowercase().as_str()))
}

/// The value of option `name` in `options` (`k=v&k=v`), names compared without case,
/// percent-decoded.
pub fn option(options: &str, name: &str) -> Option<String> {
    let (_, value) = pairs(options).find(|(k, _)| k.eq_ignore_ascii_case(name))?;
    decode(value).ok()
}

/// Whether the driver gets option `name` from `ClientOptions` instead of the string.
fn is_driver_option(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authsource" | "replicaset" | "authmechanism" | "tls" | "ssl"
    ) || lower.starts_with("tls")
}

/// The connection string the driver parses: no user, no password, ever, and none of the
/// options the driver gets from `ClientOptions` instead (`authSource`, `replicaSet`,
/// `authMechanism`, `tls`, `ssl`, `tls*`; plan decision 20).
pub fn connection_string(host: &str, port: u16, p: &MongoParams, database: Option<&str>) -> String {
    let mut out = String::from(if p.srv {
        "mongodb+srv://"
    } else {
        "mongodb://"
    });
    if host.contains(':') {
        out.push_str(&format!("[{host}]"));
    } else {
        out.push_str(host);
    }
    if !p.srv {
        out.push_str(&format!(":{port}"));
    }
    out.push('/');
    if let Some(db) = database {
        out.push_str(&encode(db));
    }
    let query: Vec<&str> = p
        .options
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| !is_driver_option(pair.split_once('=').map_or(*pair, |(k, _)| k)))
        .collect();
    if !query.is_empty() {
        out.push('?');
        out.push_str(&query.join("&"));
    }
    out
}

/// How a connection's TLS is set up on MongoDB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsChoice {
    /// Plain connection.
    Off,
    /// TLS without checking the certificate.
    Insecure,
    /// TLS with the certificate chain and host name checked.
    Full,
}

/// What a TLS mode means on MongoDB (decision 19 of the plan, spec §7.1).
pub fn effective_tls(mode: TlsMode, p: &MongoParams) -> TlsChoice {
    match mode {
        TlsMode::Disable => TlsChoice::Off,
        TlsMode::Require => TlsChoice::Insecure,
        TlsMode::VerifyCa | TlsMode::VerifyFull => TlsChoice::Full,
        TlsMode::Prefer => {
            let said = ["tls", "ssl"]
                .iter()
                .find_map(|n| option(&p.options, n).and_then(|v| flag(&v)));
            match said {
                Some(true) => TlsChoice::Full,
                Some(false) => TlsChoice::Off,
                None if p.srv => TlsChoice::Full,
                None => TlsChoice::Off,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_srv_uri() {
        let p = parse("mongodb+srv://app:s%40cret@cluster0.abcde.mongodb.net/loja?retryWrites=true&w=majority&authSource=admin&replicaSet=atlas-xyz").unwrap();
        assert!(p.srv);
        assert_eq!(
            (p.host.as_str(), p.port, p.other_hosts),
            ("cluster0.abcde.mongodb.net", None, 0)
        );
        assert_eq!(p.user, "app");
        assert_eq!(p.password.as_ref().map(|s| s.expose()), Some("s@cret"));
        assert_eq!(p.database.as_deref(), Some("loja"));
        assert_eq!(p.auth_source.as_deref(), Some("admin"));
        assert_eq!(p.replica_set.as_deref(), Some("atlas-xyz"));
        assert_eq!(
            (p.tls, p.options.as_str()),
            (None, "retryWrites=true&w=majority")
        );
    }

    #[test]
    fn several_hosts_keep_the_first() {
        let p =
            parse("mongodb://h1:27018,h2:27019,[::1]/?tls=true&tlsCAFile=%2Fetc%2Fca.pem").unwrap();
        assert_eq!(
            (p.host.as_str(), p.port, p.other_hosts),
            ("h1", Some(27018), 2)
        );
        assert_eq!(
            (p.tls, p.tls_ca.as_deref()),
            (Some(TlsMode::VerifyFull), Some("/etc/ca.pem"))
        );
        assert_eq!(
            (p.user.as_str(), p.password.is_none(), p.options.as_str()),
            ("", true, "")
        );
        assert_eq!(parse("mongodb://[::1]:27017").unwrap().host, "::1");
    }

    #[test]
    fn tls_options_map_to_modes() {
        let tls = |q: &str| parse(&format!("mongodb://h/?{q}")).unwrap().tls;
        assert_eq!(tls("tls=false"), Some(TlsMode::Disable));
        assert_eq!(tls("ssl=true"), Some(TlsMode::VerifyFull));
        assert_eq!(tls("TLS=true&tlsInsecure=true"), Some(TlsMode::Require));
        assert_eq!(
            tls("tls=true&tlsAllowInvalidCertificates=true"),
            Some(TlsMode::Require)
        );
        assert_eq!(
            tls("tls=true&tlsAllowInvalidHostnames=true"),
            Some(TlsMode::Require)
        );
        assert_eq!(tls("w=1"), None);
    }

    #[test]
    fn secrets_and_other_mechanisms_are_refused() {
        for opt in [
            "authMechanismProperties=AWS_SESSION_TOKEN:x",
            "tlsCertificateKeyFilePassword=x",
            "tlsCertificateKeyFile=/k.pem",
            "password=x",
            "proxyPassword=x",
            // Legacy names, compared without case.
            "sslClientCertificateKeyPassword=x",
            "sslPEMKeyPassword=x",
            "SSLCLIENTCERTIFICATEKEYFILE=/k.pem",
            "sslPEMKeyFile=/k.pem",
            // Any other name with "password" in it.
            "someFuturePassword=x",
        ] {
            let name = opt.split('=').next().unwrap();
            assert_eq!(
                parse(&format!("mongodb://h/?{opt}")),
                Err(UriError::Secret(name.into()))
            );
            assert_eq!(check_options(opt), Err(UriError::Secret(name.into())));
        }
        assert_eq!(
            parse("mongodb://h/?authMechanism=MONGODB-X509"),
            Err(UriError::Mechanism("MONGODB-X509".into()))
        );
        assert_eq!(
            parse("mongodb://h/?authMechanism=SCRAM-SHA-256")
                .unwrap()
                .options,
            "authMechanism=SCRAM-SHA-256"
        );
        assert!(has_proxy("w=1&proxyHost=p") && !has_proxy("w=1"));
        // Options that hold no secret still pass.
        assert_eq!(
            check_options("tls=true&tlsCAFile=/ca.pem&appName=a&w=majority&proxyHost=p"),
            Ok(())
        );
    }

    #[test]
    fn masked_hides_the_password_and_secret_options() {
        for (uri, want) in [
            ("mongodb://u:pw@h/?w=1", "mongodb://u:••@h/?w=1"),
            (
                "mongodb+srv://app:s%40cret@c.net/loja",
                "mongodb+srv://app:••••••••@c.net/loja",
            ),
            // Unencoded `@`, `/` and `?` in the password: everything up to the last `@`.
            ("mongodb://u:p@s/s?x@h:1", "mongodb://u:•••••••@h:1"),
            (
                "mongodb://u:pw@h/?authMechanism=GSSAPI",
                "mongodb://u:••@h/?authMechanism=GSSAPI",
            ),
            (
                "mongodb://h/?w=1&password=abc&tlsCertificateKeyFilePassword=xy",
                "mongodb://h/?w=1&password=•••&tlsCertificateKeyFilePassword=••",
            ),
            ("mongodb://u@h:27017/db", "mongodb://u@h:27017/db"),
            (
                "mongodb://h:27017/?appName=x",
                "mongodb://h:27017/?appName=x",
            ),
            // Half typed.
            ("mongodb://u:pas", "mongodb://u:pas"),
            ("u:pw@h", "u:••@h"),
            ("", ""),
        ] {
            assert_eq!(masked(uri), want, "{uri}");
        }
    }

    #[test]
    fn masked_hides_secret_options_anywhere() {
        for (uri, want) in [
            (
                "mongodb://h/?password=secret&appName=x@y",
                "mongodb://h/?password=••••••&appName=x@y",
            ),
            ("mongodb://h/?password=a@b", "mongodb://h/?password=•••"),
            (
                "mongodb://h/?appName=a@b&tlsCertificateKeyFilePassword=k",
                "mongodb://h/?appName=a@b&tlsCertificateKeyFilePassword=•",
            ),
            (
                "mongodb://u:p@h/?appName=x&proxyPassword=zz",
                "mongodb://u:•@h/?appName=x&proxyPassword=••",
            ),
        ] {
            assert_eq!(masked(uri), want, "{uri}");
        }
        assert_eq!(
            masked_options("appName=x&password=abc&w=1"),
            "appName=x&password=•••&w=1"
        );
        assert_eq!(masked_options("passw"), "passw", "a name still being typed");
        assert_eq!(masked_options("PASSWORD=ab"), "PASSWORD=••");
        // The first pair, with nothing or a `?` before it.
        for (options, want) in [
            ("password=x&appName=y", "password=•&appName=y"),
            ("?password=x", "?password=•"),
            (
                "tlsCertificateKeyFile=/k.pem",
                "tlsCertificateKeyFile=••••••",
            ),
            (
                "?tlsCertificateKeyFile=/k.pem",
                "?tlsCertificateKeyFile=••••••",
            ),
            ("password=é?ü&w=1", "password=•••&w=1"),
        ] {
            let got = masked_options(options);
            assert_eq!(got, want, "{options}");
            assert_eq!(got.chars().count(), options.chars().count(), "{options}");
        }
    }

    #[test]
    fn unencoded_separators_in_the_credentials_are_refused() {
        for scheme in ["mongodb://", "mongodb+srv://"] {
            for rest in ["ana:12/ss@h", "ana:P@ss/w0rd@h/db", "ana:12?x@h"] {
                let uri = format!("{scheme}{rest}");
                assert_eq!(parse(&uri), Err(UriError::Unencoded), "{uri}");
            }
        }
        // Encoded, the same characters pass.
        let p = parse("mongodb://h/db?appName=a%40b").unwrap();
        assert_eq!(
            (p.host.as_str(), p.database.as_deref(), p.options.as_str()),
            ("h", Some("db"), "appName=a%40b")
        );
        let p = parse("mongodb://ana:p%2Fw@h").unwrap();
        assert_eq!((p.host.as_str(), p.user.as_str()), ("h", "ana"));
        assert_eq!(p.password.as_ref().map(Secret::expose), Some("p/w"));
        // The message names no part of the URI.
        let m = UriError::Unencoded.message();
        assert!(
            m.contains("%40") && !m.contains("ana") && !m.contains("w0rd"),
            "{m}"
        );
        // `masked`, which fails closed on what `parse` refuses, hides exactly the
        // password of a URI `parse` accepts.
        for (uri, raw) in [
            ("mongodb://ana:p%2Fw@h/db?appName=a%40b", "p%2Fw"),
            ("mongodb://ana:p@q@h:1/db", "p@q"),
            ("mongodb+srv://ana:a%3Fb@c.net/?w=1", "a%3Fb"),
        ] {
            assert!(parse(uri).is_ok(), "{uri}");
            assert_eq!(
                masked(uri),
                uri.replace(raw, &"•".repeat(raw.len())),
                "{uri}"
            );
        }
    }

    #[test]
    fn srv_uris_take_no_port() {
        for uri in [
            "mongodb+srv://c.net:27017/db",
            "mongodb+srv://app@c.net:1",
            "MONGODB+SRV://[::1]:27017",
        ] {
            assert_eq!(parse(uri), Err(UriError::SrvPort), "{uri}");
        }
        assert_eq!(parse("mongodb+srv://c.net/db").unwrap().port, None);
        assert_eq!(parse("mongodb://c.net:27018").unwrap().port, Some(27018));
        assert!(UriError::SrvPort.message().contains("mongodb+srv://"));
    }

    #[test]
    fn malformed_uris() {
        assert_eq!(parse("postgres://h"), Err(UriError::NotMongo));
        assert_eq!(parse("mongodb://"), Err(UriError::NoHost));
        assert_eq!(parse("mongodb://h:99999"), Err(UriError::BadPort));
        assert_eq!(parse("mongodb://a%ZZ@h"), Err(UriError::BadEncoding));
    }

    #[test]
    fn errors_have_localized_messages() {
        assert!(UriError::Secret("password".into())
            .message()
            .contains("password"));
        assert!(UriError::Mechanism("X".into()).message().contains('X'));
        assert!(!UriError::NoHost.message().is_empty());
    }

    #[test]
    fn connection_string_never_holds_credentials() {
        let p = MongoParams {
            options: "w=majority".into(),
            ..Default::default()
        };
        assert_eq!(
            connection_string("db", 27017, &p, Some("loja")),
            "mongodb://db:27017/loja?w=majority"
        );
        let srv = MongoParams {
            srv: true,
            ..Default::default()
        };
        assert_eq!(
            connection_string("cluster0.x.net", 27017, &srv, None),
            "mongodb+srv://cluster0.x.net/"
        );
        assert_eq!(
            connection_string("::1", 27017, &MongoParams::default(), Some("a/b")),
            "mongodb://[::1]:27017/a%2Fb"
        );
        let all = MongoParams {
            auth_source: Some("admin".into()),
            replica_set: Some("rs".into()),
            ..p
        };
        assert!(!connection_string("db", 1, &all, None).contains('@'));
        let opts = MongoParams {
            options: "authMechanism=SCRAM-SHA-256&tls=true&tlsInsecure=true&w=1".into(),
            ..Default::default()
        };
        assert_eq!(
            connection_string("db", 27017, &opts, None),
            "mongodb://db:27017/?w=1"
        );
        assert_eq!(
            option(&opts.options, "AUTHMECHANISM").as_deref(),
            Some("SCRAM-SHA-256")
        );
        assert_eq!(option("w=1", "tls"), None);
    }

    #[test]
    fn mongodb_default_tls() {
        let srv = MongoParams {
            srv: true,
            ..Default::default()
        };
        let plain = MongoParams::default();
        let opt = |o: &str| MongoParams {
            options: o.into(),
            ..Default::default()
        };
        assert_eq!(effective_tls(TlsMode::Prefer, &srv), TlsChoice::Full);
        assert_eq!(effective_tls(TlsMode::Prefer, &plain), TlsChoice::Off);
        assert_eq!(
            effective_tls(TlsMode::Prefer, &opt("tls=true")),
            TlsChoice::Full
        );
        assert_eq!(
            effective_tls(TlsMode::Prefer, &opt("ssl=true")),
            TlsChoice::Full
        );
        assert_eq!(effective_tls(TlsMode::Disable, &srv), TlsChoice::Off);
        assert_eq!(effective_tls(TlsMode::Require, &plain), TlsChoice::Insecure);
        assert_eq!(effective_tls(TlsMode::VerifyCa, &plain), TlsChoice::Full);
        assert_eq!(effective_tls(TlsMode::VerifyFull, &plain), TlsChoice::Full);
    }
}
