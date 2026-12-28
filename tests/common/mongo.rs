//! The MongoDB servers of `compose.yaml` seen from the tests: the test's own
//! driver client (to seed and check data), the [`Scratch`] collections and
//! databases dropped at the end of a test, the saved connection the CLI and the
//! MCP server read ([`mongo_toml`]), and what a test needs to check a write from
//! outside: the documents that stayed, a filter that keeps the server busy
//! ([`busy_filter`]), whether a transaction was left open, and a network that loses
//! the answer to an operation ([`LostAnswer`]).

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use bson::{doc, Bson, Document};
use mongodb::options::{ClientOptions, Credential, ServerAddress};
use mongodb::Client;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use databasetui::config::connections::ConnectionParams;

use super::net::{config, enabled, running, Target, MONGO, MONGO_AUTH, MONGO_RS, PASSWORD};

/// The database every test works in.
pub const DB: &str = "dbtui";

/// How long a server keeps a transaction open unless it is told otherwise.
const TX_LIFETIME: Duration = Duration::from_secs(60);

/// The running MongoDB targets, or none when the tests are skipped. The first call of a process
/// gives the replica set its own limit of a transaction's life back: a test that lowers it
/// ([`ShortLife`]) may have been killed in an earlier run.
pub fn targets() -> Vec<Target> {
    static RESTORED: Once = Once::new();
    if !enabled() {
        return Vec::new();
    }
    let targets = running(&MONGO);
    if let Some(t) = targets.iter().find(|t| t.name == MONGO_RS) {
        RESTORED.call_once(|| set_tx_lifetime(t, TX_LIFETIME).unwrap());
    }
    targets
}

/// Sets how long `t` keeps a transaction open, from a thread of its own: the test's runtime
/// may be gone (or be unwinding).
fn set_tx_lifetime(t: &Target, lifetime: Duration) -> std::thread::Result<()> {
    let opts = client_options(t);
    let seconds = i32::try_from(lifetime.as_secs()).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let admin = Client::with_options(opts).unwrap().database("admin");
            let cmd = doc! {"setParameter": 1, "transactionLifetimeLimitSeconds": seconds};
            admin.run_command(cmd).await.unwrap();
        });
    })
    .join()
}

/// Whoever has a transaction on the replica set, which is the whole server's, or shortens its
/// life ([`ShortLife`]).
static LIFETIME: RwLock<()> = RwLock::const_new(());

/// For a test with transactions that may last: while it is held, no test of this process
/// shortens their life.
pub async fn long_life() -> RwLockReadGuard<'static, ()> {
    LIFETIME.read().await
}

/// While it lives, the server ends a transaction three seconds after it opened. No other
/// test of this process that said so ([`long_life`]) runs meanwhile; the other processes run
/// one after the other. The limit is put back at the end, also when the test panics.
pub struct ShortLife {
    target: Target,
    _alone: RwLockWriteGuard<'static, ()>,
}

impl ShortLife {
    /// The limit.
    pub const LIMIT: Duration = Duration::from_secs(3);

    /// Waits for the tests that have transactions, and lowers the limit of `t`.
    pub async fn on(t: &Target) -> ShortLife {
        let alone = LIFETIME.write().await;
        // Made first: whatever happens to the change, it is undone.
        let short = ShortLife {
            target: *t,
            _alone: alone,
        };
        set_tx_lifetime(t, ShortLife::LIMIT).unwrap();
        short
    }
}

impl Drop for ShortLife {
    fn drop(&mut self) {
        let restored = set_tx_lifetime(&self.target, TX_LIFETIME);
        if restored.is_err() && !std::thread::panicking() {
            panic!("could not restore the lifetime of the transactions");
        }
    }
}

/// Driver options for the test's own client on `t`: straight to the published port,
/// as `dbtui` (in `admin`) when the server has authentication.
pub fn client_options(t: &Target) -> ClientOptions {
    let mut opts = ClientOptions::builder()
        .hosts(vec![ServerAddress::Tcp {
            host: "127.0.0.1".into(),
            port: Some(t.port),
        }])
        .direct_connection(true)
        .build();
    if let ConnectionParams::Network { user, .. } = &config(t).params {
        if !user.is_empty() {
            opts.credential = Some(
                Credential::builder()
                    .username(user.clone())
                    .password(PASSWORD.to_owned())
                    .source("admin".to_owned())
                    .build(),
            );
        }
    }
    opts
}

/// The test's own client on `t`, to seed and check data.
pub fn client(t: &Target) -> Client {
    Client::with_options(client_options(t)).unwrap()
}

/// Collections of one test on one target, dropped when this goes out of scope (also when
/// the test panics).
pub struct Scratch {
    opts: ClientOptions,
    names: Vec<String>,
    /// The database the collections live in (`DB` unless made by `Scratch::database`).
    db: String,
    /// Drop the whole database instead of the collections.
    whole: bool,
}

impl Scratch {
    /// The collection `t_<test>_<pid>` on `t` (and any other name pushed later).
    pub fn new(t: &Target, test: &str) -> Scratch {
        Scratch {
            opts: client_options(t),
            names: vec![format!("t_{test}_{}", std::process::id())],
            db: DB.to_owned(),
            whole: false,
        }
    }

    /// A database of its own, `dbtui_<test>_<pid>`, dropped whole at the end.
    pub fn database(t: &Target, test: &str) -> Scratch {
        Scratch {
            opts: client_options(t),
            names: Vec::new(),
            db: format!("dbtui_{test}_{}", std::process::id()),
            whole: true,
        }
    }

    /// The database the test works in.
    pub fn db(&self) -> &str {
        &self.db
    }

    /// The main collection's name.
    pub fn name(&self) -> &str {
        &self.names[0]
    }

    /// Also drop `name` at the end.
    pub fn also(&mut self, name: String) -> &str {
        self.names.push(name);
        self.names.last().unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A runtime of its own: the test's may be gone (or be unwinding).
        let (opts, names) = (self.opts.clone(), std::mem::take(&mut self.names));
        let (db_name, whole) = (self.db.clone(), self.whole);
        let dropped = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let db = Client::with_options(opts).unwrap().database(&db_name);
                if whole {
                    db.drop().await.unwrap();
                    return;
                }
                for name in names {
                    db.collection::<Document>(&name).drop().await.unwrap();
                }
            });
        })
        .join();
        if dropped.is_err() && !std::thread::panicking() {
            panic!("could not drop the test collections");
        }
    }
}

/// Inserts `docs` into collection `name` of database `db` on `t`.
pub async fn seed(t: &Target, db: &str, name: &str, docs: Vec<Document>) {
    client(t)
        .database(db)
        .collection::<Document>(name)
        .insert_many(docs)
        .await
        .unwrap_or_else(|e| panic!("{}: seeding {name}: {e}", t.name));
}

/// A `[[connection]]` of `connections.toml` with id `id` and name `name` to `t`, database
/// `dbtui`, without TLS. On `mongo80` the user is `dbtui`, defined in `admin`, with the
/// password from the keyring (which the CLI and the MCP server find in the environment
/// first); on the servers without authentication there is no user and no password.
pub fn mongo_toml(id: &str, name: &str, t: &Target, production: bool) -> String {
    let (user, password, mongo) = if t.name == MONGO_AUTH {
        (
            "dbtui",
            "keyring",
            "\n[connection.mongo]\nauth_source = \"admin\"\n",
        )
    } else {
        ("", "none", "")
    };
    format!(
        "[[connection]]\nid = \"{id}\"\nname = \"{name}\"\nkind = \"mongodb\"\n\
         production = {production}\nhost = \"127.0.0.1\"\nport = {}\nuser = \"{user}\"\n\
         database = \"{DB}\"\npassword = \"{password}\"\ntls = \"disable\"\n{mongo}\n",
        t.port
    )
}

/// The documents of collection `name` of database [`DB`] on `t`, by `_id`.
pub async fn docs(t: &Target, name: &str) -> Vec<Document> {
    let coll = client(t).database(DB).collection::<Document>(name);
    let mut cursor = coll.find(doc! {}).sort(doc! {"_id": 1}).await.unwrap();
    let mut out = Vec::new();
    while cursor.advance().await.unwrap() {
        out.push(cursor.deserialize_current().unwrap());
    }
    out
}

/// The `_id`s of [`docs`].
pub async fn ids(t: &Target, name: &str) -> Vec<Bson> {
    let docs = docs(t, name).await;
    docs.into_iter()
        .map(|mut d| d.remove("_id").unwrap())
        .collect()
}

/// A filter, as JavaScript source, that matches every document and keeps the server busy for
/// 30 s at each one that has `slow: true`. `$where` works the same on 6.0 and 8.0, for reads
/// and writes, in a transaction or not, and `killOp` stops it. The server goes through a small
/// new collection in the order of insertion, so the documents before a slow one are done.
pub fn busy_filter() -> &'static str {
    "{$where: \"function() { const t = Date.now(); \
     while (this.slow && Date.now() - t < 30000) {} return true }\"}"
}

/// The transactions open on the server of `client`, each by its session and number, whether an
/// operation of it runs now or not.
pub async fn open_transactions(client: &Client) -> Vec<Document> {
    let pipeline = [
        doc! {"$currentOp": {"allUsers": true, "idleSessions": true}},
        doc! {"$match": {"transaction.parameters.autocommit": false}},
        doc! {"$project": {
            "session": "$lsid.id",
            "number": "$transaction.parameters.txnNumber",
        }},
    ];
    let mut cursor = client.database("admin").aggregate(pipeline).await.unwrap();
    let mut out = Vec::new();
    while cursor.advance().await.unwrap() {
        out.push(cursor.deserialize_current().unwrap());
    }
    out
}

/// Checks that whoever wrote to `name` on `t` left no transaction behind: another client
/// changes every document at once, and each transaction open now ends well before the 60 s
/// after which the server ends it by itself. It waits, because the tests that run meanwhile
/// have theirs.
pub async fn assert_no_transaction_left(t: &Target, name: &str) {
    let client = client(t);
    let left = open_transactions(&client).await;
    let coll = client.database(DB).collection::<Document>(name);
    let touch = coll.update_many(doc! {}, doc! {"$inc": {"touched": 1}});
    tokio::time::timeout(Duration::from_secs(5), async move { touch.await })
        .await
        .unwrap_or_else(|_| panic!("{}: {name} is still locked", t.name))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let open = open_transactions(&client).await;
        let still: Vec<&Document> = left.iter().filter(|tx| open.contains(tx)).collect();
        if still.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{}: transactions left open: {still:?}",
            t.name
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The URL of `t`'s database for the CLI, through `port` of this machine, with `options`
/// (`a=1&b=2`) in its query string. The password goes in `DATABASETUI_PASSWORD`.
pub fn mongo_url(t: &Target, port: u16, options: &str) -> String {
    let (user, auth) = if t.name == MONGO_AUTH {
        ("dbtui@", "authSource=admin&")
    } else {
        ("", "")
    };
    format!("mongodb://{user}localhost:{port}/{DB}?{auth}{options}")
}

/// Looks for a word in what a client sends, and may make it wait there.
struct Gate {
    word: &'static str,
    /// Whether the word came.
    seen: AtomicBool,
    /// Whether what holds the word waits.
    shut: AtomicBool,
}

impl Gate {
    fn new(word: &'static str, shut: bool) -> Arc<Gate> {
        Arc::new(Gate {
            word,
            seen: AtomicBool::new(false),
            shut: AtomicBool::new(shut),
        })
    }

    /// Whether `bytes` hold the word; when they do and the gate is shut, once it opens.
    fn pass(&self, bytes: &[u8]) -> bool {
        let word = self.word.as_bytes();
        let found = bytes.windows(word.len()).any(|w| w == word);
        if found {
            self.seen.store(true, Ordering::SeqCst);
            while self.shut.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        found
    }
}

/// A port that leads to a server until a client sends a given word: from there on, that
/// connection never gets another byte; it may also hold back what the client sent
/// ([`LostAnswer::late`]). Only for a connection with `directConnection=true`, or
/// the driver goes on to the address the replica set gives.
pub struct LostAnswer {
    /// The port, on this machine.
    pub port: u16,
    /// For the word.
    gate: Arc<Gate>,
    /// For another word, whose answers are not lost.
    other: Option<Arc<Gate>>,
    /// Whether the server answered and the answer was lost.
    lost: Arc<AtomicBool>,
}

impl LostAnswer {
    /// One before `t`, for what holds `word`; `delivered` is whether that reaches the server,
    /// so that only its answer is lost. It lasts until the process ends.
    pub fn start(t: &Target, word: &'static str, delivered: bool) -> LostAnswer {
        LostAnswer::new(t, Gate::new(word, false), delivered, None)
    }

    /// One before `t` where what holds `word` waits until [`LostAnswer::let_go`], even if the
    /// client hangs up meanwhile: a slow network.
    pub fn late(t: &Target, word: &'static str) -> LostAnswer {
        LostAnswer::new(t, Gate::new(word, true), true, None)
    }

    /// [`LostAnswer::late`] where what holds `other` waits too, until
    /// [`LostAnswer::let_other_go`]; its answers come back.
    pub fn late_before(t: &Target, word: &'static str, other: &'static str) -> LostAnswer {
        let other = Gate::new(other, true);
        LostAnswer::new(t, Gate::new(word, true), true, Some(other))
    }

    fn new(t: &Target, gate: Arc<Gate>, delivered: bool, other: Option<Arc<Gate>>) -> LostAnswer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = ("127.0.0.1", t.port);
        let lost = Arc::new(AtomicBool::new(false));
        let any_lost = lost.clone();
        let gates = (gate.clone(), other.clone());
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let server = TcpStream::connect(server).unwrap();
                // Of this connection: the word went by.
                let cut = Arc::new(AtomicBool::new(false));
                let (from, to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                let (cutting, any_lost) = (cut.clone(), any_lost.clone());
                let (gate, other) = gates.clone();
                std::thread::spawn(move || {
                    copy(from, to, |bytes| {
                        if gate.pass(bytes) {
                            cutting.store(true, Ordering::SeqCst);
                        }
                        if let Some(other) = &other {
                            other.pass(bytes);
                        }
                        delivered || !cutting.load(Ordering::SeqCst)
                    })
                });
                std::thread::spawn(move || {
                    copy(server, client, |_| {
                        let cut = cut.load(Ordering::SeqCst);
                        any_lost.fetch_or(cut, Ordering::SeqCst);
                        !cut
                    })
                });
            }
        });
        LostAnswer {
            port,
            gate,
            other,
            lost,
        }
    }

    /// Whether the client sent the word.
    pub fn has_seen_one(&self) -> bool {
        self.gate.seen.load(Ordering::SeqCst)
    }

    /// Lets what [`LostAnswer::late`] holds go on to the server.
    pub fn let_go(&self) {
        self.gate.shut.store(false, Ordering::SeqCst);
    }

    /// Whether the client sent the other word of [`LostAnswer::late_before`].
    pub fn has_seen_other(&self) -> bool {
        let other = self.other.as_ref();
        other.is_some_and(|gate| gate.seen.load(Ordering::SeqCst))
    }

    /// Lets what holds the other word go on to the server.
    pub fn let_other_go(&self) {
        if let Some(gate) = &self.other {
            gate.shut.store(false, Ordering::SeqCst);
        }
    }

    /// Whether an answer was lost: what it answered has run.
    pub fn has_lost_one(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }
}

/// Copies what `from` sends to `to`, but what `passes` refuses, until either closes; then
/// tells `to` that nothing else comes, so that it still gets what was copied.
fn copy(mut from: TcpStream, mut to: TcpStream, passes: impl Fn(&[u8]) -> bool) {
    let mut buffer = [0; 64 * 1024];
    while let Ok(n @ 1..) = from.read(&mut buffer) {
        if passes(&buffer[..n]) && to.write_all(&buffer[..n]).is_err() {
            break;
        }
    }
    let _ = from.shutdown(Shutdown::Read);
    let _ = to.shutdown(Shutdown::Write);
}
