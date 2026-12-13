//! A SOCKS5 front for one tunnel lease (spec §7.1), for drivers that must
//! keep TLS end to end with the database's real host name while the bytes
//! travel through the SSH tunnel's Unix socket (the MongoDB driver).
//!
//! It listens on `127.0.0.1` on a free port, speaks only the username and
//! password method (RFC 1929) with random credentials, accepts `CONNECT`
//! to the connection's own host and port and nothing else, and forwards
//! every accepted connection to the lease's socket.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use ring::rand::{SecureRandom, SystemRandom};
use tokio::io::{copy_bidirectional, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UnixStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use super::TunnelLease;

/// How long a client has to finish the handshake.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);

/// The pause after a failed accept (out of file descriptors, say), so the loop does not
/// spin while it keeps failing.
const ACCEPT_RETRY: Duration = Duration::from_millis(50);

/// A SOCKS5 proxy on `127.0.0.1` for one lease (spec §7.1): random credentials,
/// `CONNECT` only to the connection's host and port, forwarded to the tunnel's socket.
/// Dropping it stops the listener and every connection it carries.
pub struct SocksFront {
    addr: SocketAddr,
    username: String,
    password: String,
    /// The accept loop; it owns the connection tasks, so aborting it ends them too.
    task: JoinHandle<()>,
}

impl SocksFront {
    /// Starts a front for `lease` that accepts `CONNECT host:port` only.
    pub async fn start(lease: TunnelLease, host: &str, port: u16) -> std::io::Result<SocksFront> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let username = random_hex()?;
        let password = random_hex()?;
        let dest = Dest {
            host: host.to_owned(),
            port,
        };
        let task = tokio::spawn(accept_loop(
            listener,
            lease,
            username.clone(),
            password.clone(),
            dest,
        ));
        Ok(SocksFront {
            addr,
            username,
            password,
            task,
        })
    }

    /// The address to give the driver as its proxy.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The proxy's user name.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The proxy's password.
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl Drop for SocksFront {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 16 random bytes as 32 lowercase hex digits.
fn random_hex() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| std::io::Error::other("no random bytes"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

async fn accept_loop(
    listener: TcpListener,
    lease: TunnelLease,
    user: String,
    password: String,
    dest: Dest,
) {
    // Dropped with this task: aborts every connection still running.
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    tokio::time::sleep(ACCEPT_RETRY).await;
                    continue;
                };
                let (lease, user, password, dest) =
                    (lease.clone(), user.clone(), password.clone(), dest.clone());
                conns.spawn(async move {
                    let _ = carry(stream, &lease, &user, &password, &dest).await;
                });
            }
            Some(_) = conns.join_next() => {}
        }
    }
}

/// One client: handshake, then bytes both ways to the lease's socket.
async fn carry(
    mut client: tokio::net::TcpStream,
    lease: &TunnelLease,
    user: &str,
    password: &str,
    dest: &Dest,
) -> std::io::Result<()> {
    match timeout(
        HANDSHAKE_LIMIT,
        handshake(&mut client, user, password, dest),
    )
    .await
    {
        Ok(Ok(())) => {}
        _ => return Ok(()),
    }
    let mut upstream = UnixStream::connect(lease.endpoint()).await?;
    copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

/// The destination a front accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dest {
    pub host: String,
    pub port: u16,
}

/// Why a handshake did not end in a tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocksRefusal {
    NoAcceptableMethod,
    BadCredentials,
    CommandNotSupported,
    NotAllowed,
    Malformed,
}

const VERSION: u8 = 5;
const METHOD_USER_PASS: u8 = 2;
const METHOD_NONE_ACCEPTABLE: u8 = 0xFF;
const CMD_CONNECT: u8 = 1;
const REPLY_OK: u8 = 0;
const REPLY_NOT_ALLOWED: u8 = 2;
const REPLY_COMMAND_NOT_SUPPORTED: u8 = 7;
const REPLY_ADDRESS_NOT_SUPPORTED: u8 = 8;

/// Runs the SOCKS5 handshake on `s` (RFC 1928 and RFC 1929): `Ok` after a CONNECT to
/// `dest` with the right credentials, once the success reply is written.
pub(crate) async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    user: &str,
    password: &str,
    dest: &Dest,
) -> Result<(), SocksRefusal> {
    // Method selection.
    let [ver, n] = read_array(s).await?;
    if ver != VERSION {
        return Err(SocksRefusal::Malformed);
    }
    let methods = read_vec(s, n.into()).await?;
    if !methods.contains(&METHOD_USER_PASS) {
        write(s, &[VERSION, METHOD_NONE_ACCEPTABLE]).await?;
        return Err(SocksRefusal::NoAcceptableMethod);
    }
    write(s, &[VERSION, METHOD_USER_PASS]).await?;

    // Username and password (RFC 1929).
    let [sub, ulen] = read_array(s).await?;
    if sub != 1 {
        return Err(SocksRefusal::Malformed);
    }
    let given_user = read_vec(s, ulen.into()).await?;
    let [plen] = read_array(s).await?;
    let given_pass = read_vec(s, plen.into()).await?;
    // Both are always compared, so a wrong user name does not answer faster.
    let user_ok = same(&given_user, user.as_bytes());
    let pass_ok = same(&given_pass, password.as_bytes());
    if !(user_ok & pass_ok) {
        write(s, &[1, 1]).await?;
        return Err(SocksRefusal::BadCredentials);
    }
    write(s, &[1, 0]).await?;

    // The request.
    let [ver, cmd, _rsv, atyp] = read_array(s).await?;
    if ver != VERSION {
        return Err(SocksRefusal::Malformed);
    }
    let allowed = match atyp {
        1 => {
            let ip: [u8; 4] = read_array(s).await?;
            dest.host.parse::<IpAddr>() == Ok(IpAddr::from(ip))
        }
        4 => {
            let ip: [u8; 16] = read_array(s).await?;
            dest.host.parse::<IpAddr>() == Ok(IpAddr::from(ip))
        }
        3 => {
            let [len] = read_array(s).await?;
            let name = read_vec(s, len.into()).await?;
            dest.host.parse::<IpAddr>().is_err() && name.eq_ignore_ascii_case(dest.host.as_bytes())
        }
        _ => {
            reply(s, REPLY_ADDRESS_NOT_SUPPORTED).await?;
            return Err(SocksRefusal::Malformed);
        }
    };
    let port = u16::from_be_bytes(read_array(s).await?);
    if cmd != CMD_CONNECT {
        reply(s, REPLY_COMMAND_NOT_SUPPORTED).await?;
        return Err(SocksRefusal::CommandNotSupported);
    }
    if !allowed || port != dest.port {
        reply(s, REPLY_NOT_ALLOWED).await?;
        return Err(SocksRefusal::NotAllowed);
    }
    reply(s, REPLY_OK).await?;
    Ok(())
}

/// Equal contents, without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn reply<S: AsyncWrite + Unpin>(s: &mut S, code: u8) -> Result<(), SocksRefusal> {
    // Bound address 0.0.0.0:0.
    write(s, &[VERSION, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

async fn write<S: AsyncWrite + Unpin>(s: &mut S, bytes: &[u8]) -> Result<(), SocksRefusal> {
    s.write_all(bytes)
        .await
        .map_err(|_| SocksRefusal::Malformed)
}

async fn read_array<S: AsyncRead + Unpin, const N: usize>(
    s: &mut S,
) -> Result<[u8; N], SocksRefusal> {
    let mut buf = [0u8; N];
    s.read_exact(&mut buf)
        .await
        .map_err(|_| SocksRefusal::Malformed)?;
    Ok(buf)
}

async fn read_vec<S: AsyncRead + Unpin>(s: &mut S, len: usize) -> Result<Vec<u8>, SocksRefusal> {
    let mut buf = vec![0u8; len];
    s.read_exact(&mut buf)
        .await
        .map_err(|_| SocksRefusal::Malformed)?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::tunnel::paths_only_lease;
    use crate::ssh::tunnel::socket::tests::short_tempdir;
    use tokio::io::duplex;
    use tokio::net::{TcpStream, UnixListener};

    fn dest() -> Dest {
        Dest {
            host: "mongo80".into(),
            port: 27017,
        }
    }

    /// Client bytes: greeting with `methods`, then user/password, then CONNECT to `host:port`.
    fn client(methods: &[u8], user: &str, pass: &str, cmd: u8, host: &str, port: u16) -> Vec<u8> {
        let mut b = vec![5, methods.len() as u8];
        b.extend_from_slice(methods);
        b.extend([1, user.len() as u8]);
        b.extend(user.as_bytes());
        b.push(pass.len() as u8);
        b.extend(pass.as_bytes());
        b.extend([5, cmd, 0, 3, host.len() as u8]);
        b.extend(host.as_bytes());
        b.extend(port.to_be_bytes());
        b
    }

    async fn outcome(bytes: Vec<u8>) -> Result<(), SocksRefusal> {
        let (mut a, mut b) = duplex(1024);
        a.write_all(&bytes).await.unwrap();
        handshake(&mut b, "u", "p", &dest()).await
    }

    #[tokio::test]
    async fn handshake_rules() {
        assert_eq!(
            outcome(client(&[2], "u", "p", 1, "mongo80", 27017)).await,
            Ok(())
        );
        assert_eq!(
            outcome(client(&[2], "u", "p", 1, "MONGO80", 27017)).await,
            Ok(())
        );
        assert_eq!(
            outcome(client(&[0], "u", "p", 1, "mongo80", 27017)).await,
            Err(SocksRefusal::NoAcceptableMethod)
        );
        assert_eq!(
            outcome(client(&[2], "u", "x", 1, "mongo80", 27017)).await,
            Err(SocksRefusal::BadCredentials)
        );
        assert_eq!(
            outcome(client(&[2], "u", "p", 2, "mongo80", 27017)).await,
            Err(SocksRefusal::CommandNotSupported)
        );
        assert_eq!(
            outcome(client(&[2], "u", "p", 1, "evil", 27017)).await,
            Err(SocksRefusal::NotAllowed)
        );
        assert_eq!(
            outcome(client(&[2], "u", "p", 1, "mongo80", 22)).await,
            Err(SocksRefusal::NotAllowed)
        );
        assert_eq!(outcome(vec![4, 1, 0]).await, Err(SocksRefusal::Malformed));
    }

    #[tokio::test]
    async fn ip_literals_match_by_address() {
        let ip = Dest {
            host: "10.0.0.7".into(),
            port: 27017,
        };
        let mut ok = vec![5, 1, 2, 1, 1, b'u', 1, b'p', 5, 1, 0, 1, 10, 0, 0, 7];
        ok.extend(27017u16.to_be_bytes());
        let (mut a, mut b) = duplex(1024);
        a.write_all(&ok).await.unwrap();
        assert_eq!(handshake(&mut b, "u", "p", &ip).await, Ok(()));
        // The same address as a name (ATYP 3) is not the address.
        let (mut a, mut b) = duplex(1024);
        a.write_all(&client(&[2], "u", "p", 1, "10.0.0.7", 27017))
            .await
            .unwrap();
        assert_eq!(
            handshake(&mut b, "u", "p", &ip).await,
            Err(SocksRefusal::NotAllowed)
        );
    }

    /// Greets, logs in and asks for `mongo80:27017` through `front`; returns the stream
    /// after the success reply.
    async fn connect_through(front: &SocksFront) -> TcpStream {
        let mut s = TcpStream::connect(front.addr()).await.unwrap();
        s.write_all(&client(
            &[2],
            front.username(),
            front.password(),
            1,
            "mongo80",
            27017,
        ))
        .await
        .unwrap();
        let mut method = [0u8; 2];
        s.read_exact(&mut method).await.unwrap();
        assert_eq!(method, [5, 2]);
        let mut auth = [0u8; 2];
        s.read_exact(&mut auth).await.unwrap();
        assert_eq!(auth, [1, 0]);
        let mut rep = [0u8; 10];
        s.read_exact(&mut rep).await.unwrap();
        assert_eq!(rep[..2], [5, 0]);
        s
    }

    #[tokio::test]
    async fn front_forwards_to_the_lease_socket() {
        let dir = short_tempdir();
        let lease = paths_only_lease(dir.path(), 27017);
        // The "tunnel": an echo server on the lease's socket.
        let listener = UnixListener::bind(lease.endpoint()).unwrap();
        let echo = tokio::spawn(async move {
            loop {
                let (mut c, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    while let Ok(n) = c.read(&mut buf).await {
                        if n == 0 || c.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        let front = SocksFront::start(lease, "mongo80", 27017).await.unwrap();
        assert!(front.addr().ip().is_loopback());
        assert_eq!(front.username().len(), 32);
        assert_ne!(front.username(), front.password());

        let mut s = connect_through(&front).await;
        s.write_all(b"ping").await.unwrap();
        let mut got = [0u8; 4];
        s.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ping");

        // A client with the wrong password gets nothing through.
        let mut bad = TcpStream::connect(front.addr()).await.unwrap();
        bad.write_all(&client(&[2], front.username(), "nope", 1, "mongo80", 27017))
            .await
            .unwrap();
        let mut all = [0u8; 4];
        bad.read_exact(&mut all).await.unwrap();
        assert_eq!(all, [5, 2, 1, 1]);

        // Dropping the front closes its listener and the open connection.
        let addr = front.addr();
        drop(front);
        let mut rest = Vec::new();
        timeout(Duration::from_secs(5), s.read_to_end(&mut rest))
            .await
            .expect("open connection closed")
            .ok();
        let mut refused = false;
        for _ in 0..100 {
            if TcpStream::connect(addr).await.is_err() {
                refused = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(refused, "the listener must be gone after drop");
        echo.abort();
    }
}
