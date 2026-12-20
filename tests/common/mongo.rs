//! The MongoDB servers of `compose.yaml` seen from the tests: the test's own
//! driver client (to seed and check data), the [`Scratch`] collections and
//! databases dropped at the end of a test, and the saved connection the CLI and
//! the MCP server read ([`mongo_toml`]).

use bson::Document;
use mongodb::options::{ClientOptions, Credential, ServerAddress};
use mongodb::Client;

use databasetui::config::connections::ConnectionParams;

use super::net::{config, Target, MONGO_NO_AUTH, PASSWORD};

/// The database every test works in.
pub const DB: &str = "dbtui";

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
/// `dbtui`, without TLS. On `mongo60` (no authentication) there is no user and no password;
/// on `mongo80` the user is `dbtui`, defined in `admin`, with the password from the keyring
/// (which the CLI and the MCP server find in the environment first).
pub fn mongo_toml(id: &str, name: &str, t: &Target, production: bool) -> String {
    let (user, password, mongo) = if t.name == MONGO_NO_AUTH {
        ("", "none", "")
    } else {
        (
            "dbtui",
            "keyring",
            "\n[connection.mongo]\nauth_source = \"admin\"\n",
        )
    };
    format!(
        "[[connection]]\nid = \"{id}\"\nname = \"{name}\"\nkind = \"mongodb\"\n\
         production = {production}\nhost = \"127.0.0.1\"\nport = {}\nuser = \"{user}\"\n\
         database = \"{DB}\"\npassword = \"{password}\"\ntls = \"disable\"\n{mongo}\n",
        t.port
    )
}
