//! The fields of a MongoDB collection in the completion list: when they are
//! sampled, by which worker, and what the list shows meanwhile.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::app::{TestApp, TIMEOUT};
use common::completion::{
    close_tab, count, ctrl, ctrl_space, labels, labels_of, later, list, loaded, mongo_key,
    mongo_tab, mongo_tab_on, mongo_toml, ok_entries, pick_first, release_until, retype, run_text,
    selected_label, state, tables, text, type_slowly, warnings_about,
};
use crossterm::event::{Event, KeyCode, KeyModifiers};
use databasetui::app::completion::Trigger;
use databasetui::app::event::AppEvent;
use databasetui::app::layout::Focus;
use databasetui::app::App;
use databasetui::db::testing::{
    register_fake, register_fake_docs, FakeBehaviour, FakeDocs, FakeExec, FakeServer,
};
use databasetui::db::types::DriverKind;
use databasetui::db::worker::{MetadataRequest, SessionEvent};
use databasetui::db::DbError;
use databasetui::i18n::{tr, Msg};
use databasetui::metadata::{LoadState, MetaKey};
use databasetui::sql::complete::MetaStatus;
use databasetui::ui::modal::Modal;
use tokio::sync::Notify;

/// The request that samples `test.<collection>`, as the tree sends it.
fn sample(collection: &str) -> MetadataRequest {
    MetadataRequest::Table {
        schema: "test".into(),
        table: collection.into(),
    }
}

/// The samples of any collection that `server` was asked for.
fn samples(server: &FakeServer) -> usize {
    let requests = server.metadata_requests();
    let is_sample = |r: &&MetadataRequest| matches!(r, MetadataRequest::Table { .. });
    requests.iter().filter(is_sample).count()
}

/// A MongoDB server at `host` with `test.pedidos` (`_id`, `cliente`, `total`) and
/// `test.clientes` (`_id`, `nome`).
fn fields_behaviour(host: &str) -> FakeBehaviour {
    let pedidos = [
        ("_id", "objectId"),
        ("cliente", "string"),
        ("total", "double"),
    ];
    let clientes = [("_id", "objectId"), ("nome", "string")];
    FakeBehaviour::new(host)
        .databases(&["test"])
        .schemas(&["test"])
        .columns("test", "pedidos", &pedidos)
        .columns("test", "clientes", &clientes)
}

/// [`mongo_tab`] on `behaviour`, registered at `host`, with its collections listed.
fn fields_tab(host: &str, behaviour: FakeBehaviour) -> (TestApp, FakeServer) {
    let server = register_fake(DriverKind::Mongodb, behaviour);
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    (t, server)
}

/// [`fields_tab`] on a server whose metadata answers wait for the `Notify`, one per signal.
fn held_fields_tab(host: &str) -> (TestApp, FakeServer, Arc<Notify>) {
    let hold = Arc::new(Notify::new());
    let behaviour = fields_behaviour(host).meta_hold(hold.clone());
    let server = register_fake(DriverKind::Mongodb, behaviour);
    let mut t = mongo_tab(host, Some("test"));
    release_until(&mut t, &hold, |a| {
        loaded(a, &mongo_key(), "test") && a.metadata().schemas(&mongo_key()).is_some()
    });
    (t, server, hold)
}

fn has(app: &App, label: &str) -> bool {
    labels_of(app).iter().any(|l| l == label)
}

fn status(t: &TestApp) -> Option<MetaStatus> {
    list(t).map(|l| l.status)
}

/// Opens the node of the tree labelled `label`, from any focus.
fn expand(t: &mut TestApp, label: &str) {
    if t.app.focus() != Focus::Databases {
        t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    }
    t.select_tree_row(label);
    t.plain(KeyCode::Enter);
}

/// Opens `test` in the tree.
fn expand_test(t: &mut TestApp) {
    expand(t, "mongo");
    expand(t, "test");
    t.pump_until("the tree's collections", TIMEOUT, |a| {
        a.db_tree_rows().iter().any(|r| r.label == "pedidos")
    });
}

fn focus_editor(t: &mut TestApp) {
    t.key(KeyCode::Right, KeyModifiers::ALT);
    assert_eq!(t.app.focus(), Focus::Editor);
}

/// Review Focus 5: a name still being typed, or of no collection, samples nothing; a listed
/// one is sampled once, whatever is typed after and in every tab of the connection.
#[test]
fn fields_are_asked_once_and_only_for_a_listed_collection() {
    let host = "fake://fields_are_asked_once_and_only_for_a_listed_collection";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    for unlisted in [
        "db.pedido.find({n",
        "db.Pedidos.find({n",
        "db.nada.aggregate([{$match: {n",
        "db.getCollection('pedid').find({n",
        "db.getSiblingDB('outro').pedidos.find({n",
        // Listed, where no field goes.
        "db.pedidos.find({$a",
        "db.pedidos.aggregate([{$m",
        "db.pedidos.fi",
    ] {
        retype(&mut t, unlisted);
        assert!(list(&t).is_some(), "{unlisted:?}: the rest shows");
        ctrl_space(&mut t);
        t.pump_for(Duration::from_millis(30));
        assert!(!has(&t.app, "cliente"), "{unlisted:?}");
        assert_eq!(samples(&server), 0, "{unlisted:?}");
    }
    // Typed at once: the list never opened where the fields go.
    retype(&mut t, "");
    t.type_str("db.pedidos.find({a: {$g");
    t.app.poll_timers(later());
    assert!(has(&t.app, "$gt"));
    assert_eq!(samples(&server), 0);
    retype(&mut t, "db.pedidos.find({c");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    let item = |t: &TestApp| list(t).unwrap().items[0].clone();
    assert_eq!(
        (item(&t).label.as_str(), item(&t).detail.as_str()),
        ("cliente", "string")
    );
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    type_slowly(&mut t, "li");
    t.plain(KeyCode::Backspace);
    retype(&mut t, "db.pedidos.updateOne({_id: 1}, {$set: {to");
    assert_eq!(labels(&t), ["total"]);
    ctrl_space(&mut t);
    // Another tab of the connection.
    let first = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    assert_ne!(t.app.tabs().active().id, first);
    pick_first(&mut t);
    assert_eq!(t.app.tabs().active().database.as_deref(), Some("test"));
    type_slowly(&mut t, "db.pedidos.distinct('cl");
    assert_eq!(labels(&t), ["cliente"]);
    t.pump_for(Duration::from_millis(50));
    assert_eq!(count(&server, &sample("pedidos")), 1);
    assert_eq!(samples(&server), 1);
}

/// Moving the cursor into the arguments, or pasting them, samples nothing.
#[test]
fn moving_the_cursor_samples_nothing() {
    let host = "fake://moving_the_cursor_samples_nothing";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    t.send(AppEvent::Input(Event::Paste(
        "db.pedidos.find({cli: 1})".into(),
    )));
    for key in [KeyCode::Left; 8].into_iter().chain([KeyCode::Right; 3]) {
        t.plain(key);
        t.app.poll_timers(later());
        t.pump_for(Duration::from_millis(5));
    }
    assert!(list(&t).is_none());
    assert_eq!(samples(&server), 0);
}

#[test]
fn operators_show_while_the_fields_load() {
    let host = "fake://operators_show_while_the_fields_load";
    let (mut t, server, hold) = held_fields_tab(host);
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    let operators = labels(&t);
    assert!(
        operators.iter().all(|l| l.starts_with('$')),
        "{operators:?}"
    );
    // The item chosen stays when the fields come, above it.
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Down);
    let chosen = selected_label(&t);
    assert_eq!(chosen.as_deref(), Some(operators[2].as_str()));
    release_until(&mut t, &hold, |a| has(a, "cliente"));
    let all = [
        &["_id", "cliente", "total"].map(String::from)[..],
        &operators,
    ]
    .concat();
    assert_eq!(labels(&t), all);
    assert_eq!(selected_label(&t), chosen);
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!(samples(&server), 1);
    // So does the first one, which nobody moved to: `Enter` accepts what was on the screen.
    retype(&mut t, "db.clientes.find({");
    ctrl_space(&mut t);
    let first = selected_label(&t);
    assert_eq!(first.as_deref(), Some(operators[0].as_str()));
    release_until(&mut t, &hold, |a| has(a, "nome"));
    assert_eq!(selected_label(&t), first);
    // A key typed selects the best again.
    t.type_str("n");
    assert_eq!(selected_label(&t).as_deref(), Some("nome"));
}

/// With nothing but fields to offer, the list opens when they come: also when it was open with
/// an operator that the last key typed left out.
#[test]
fn the_list_opens_when_the_fields_it_waits_for_come() {
    for typed in ["cli", "cl"] {
        let host = format!("fake://the_list_opens_when_the_fields_it_waits_for_come_{typed}");
        let (mut t, _server, hold) = held_fields_tab(&host);
        type_slowly(&mut t, "db.pedidos.find({c");
        assert_eq!(labels(&t), ["$comment", "$jsonSchema"]);
        type_slowly(&mut t, &typed[1..]);
        assert!(list(&t).is_none(), "{typed}: {:?}", labels(&t));
        release_until(&mut t, &hold, |a| {
            a.metadata()
                .table(&mongo_key(), "test", "pedidos")
                .is_some()
        });
        assert_eq!(labels(&t), ["cliente"], "{typed}");
    }
}

/// Fields that come after the person closed the list, moved on or changed tab are kept, and
/// open nothing.
#[test]
fn late_fields_open_nothing() {
    for (how, key, mods) in [
        ("esc", KeyCode::Esc, KeyModifiers::NONE),
        ("move", KeyCode::Left, KeyModifiers::NONE),
        ("tab", KeyCode::Char('t'), KeyModifiers::CONTROL),
        ("focus", KeyCode::Char('2'), KeyModifiers::ALT),
    ] {
        // The list open with the operators, and still closed for want of an item.
        for typed in ["db.pedidos.find({$nor: [{", "db.pedidos.find({cli"] {
            let shows = typed.ends_with('{');
            let host = format!("fake://late_fields_open_nothing_{how}_{shows}");
            let (mut t, server, hold) = held_fields_tab(&host);
            type_slowly(&mut t, typed);
            if shows {
                ctrl_space(&mut t);
            }
            assert_eq!(list(&t).is_some(), shows);
            let tab = t.app.tabs().active().id;
            t.key(key, mods);
            release_until(&mut t, &hold, |a| {
                a.metadata()
                    .table(&mongo_key(), "test", "pedidos")
                    .is_some()
            });
            let still = t.app.tabs().iter().find(|t| t.id == tab).unwrap();
            assert!(still.completion.is_none(), "{how} {typed:?}");
            assert!(list(&t).is_none(), "{how} {typed:?}");
            assert_eq!(samples(&server), 1);
        }
    }
}

/// A tab left while its list waited for the fields does not open it once back there.
#[test]
fn a_tab_left_opens_nothing_once_back() {
    let host = "fake://a_tab_left_opens_nothing_once_back";
    let (mut t, _server, hold) = held_fields_tab(host);
    let tab = t.app.tabs().active().id;
    ctrl(&mut t, 't');
    t.key(KeyCode::PageUp, KeyModifiers::CONTROL);
    type_slowly(&mut t, "db.pedidos.find({cli");
    // With the mouse: any key would drop the wait too.
    for (title, first) in [("console-2", false), ("console-1", true)] {
        let (x, y) = t.find_on_screen(title);
        t.click(x, y);
        assert_eq!(t.app.tabs().active().id == tab, first);
    }
    assert_eq!(t.app.focus(), Focus::Editor);
    release_until(&mut t, &hold, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    assert!(list(&t).is_none(), "{:?}", labels(&t));
}

#[test]
fn a_failed_sample_is_not_retried_on_each_key() {
    let host = "fake://a_failed_sample_is_not_retried_on_each_key";
    let denied = DbError::Query {
        message: "not authorized on test".into(),
        position: None,
    };
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, denied.clone()),
    );
    let asked = || {
        let ops = server.ops();
        ops.iter()
            .filter(|o| *o == "aggregate test.pedidos")
            .count()
    };
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    assert!(has(&t.app, "$and"), "the operators show");
    assert!(t.screen().contains(tr(Msg::CompletionMetaFailed)));
    let noted = |a: &App| warnings_about(a, "test.pedidos");
    t.pump_until("the notice", TIMEOUT, |a| noted(a) == 1);
    assert_eq!(asked(), 1);
    type_slowly(&mut t, "co");
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    t.plain(KeyCode::Backspace);
    retype(&mut t, "db.pedidos.find({$or: [{e");
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    t.pump_for(Duration::from_millis(50));
    assert_eq!((asked(), noted(&t.app)), (1, 1));
    // Opening the collection in the tree asks again.
    expand_test(&mut t);
    expand(&mut t, "pedidos");
    t.pump_until("the tree's fields", TIMEOUT, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    focus_editor(&mut t);
    retype(&mut t, "db.pedidos.find({c");
    assert_eq!(labels(&t)[0], "cliente");
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!(asked(), 2);
}

/// `Ctrl+Space` loads again what failed, as it does on SQL.
#[test]
fn ctrl_space_asks_a_failed_sample_again() {
    let host = "fake://ctrl_space_asks_a_failed_sample_again";
    let timeout = DbError::Query {
        message: "operation exceeded time limit".into(),
        position: None,
    };
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, timeout),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
}

#[test]
fn ddl_and_refresh_ask_again() {
    let host = "fake://ddl_and_refresh_ask_again";
    let ddl = "db.pedidos.createIndex({total: 1})";
    let (mut t, server) = fields_tab(host, fields_behaviour(host).respond(ddl, FakeExec::Ddl));
    let filter = "db.pedidos.find({c";
    retype(&mut t, filter);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    assert_eq!(samples(&server), 1);
    // After a DDL statement: when the fields are needed again, the old ones showing meanwhile.
    ctrl(&mut t, 'a');
    t.plain(KeyCode::Delete);
    run_text(&mut t, ddl);
    t.pump_until("the reload", TIMEOUT, |a| {
        count(&server, &tables("test")) == 2 && loaded(a, &mongo_key(), "test")
    });
    t.pump_for(Duration::from_millis(50));
    assert_eq!(samples(&server), 1, "nothing asked for them yet");
    retype(&mut t, filter);
    assert_eq!(labels(&t)[0], "cliente");
    t.pump_until("the new fields", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        samples(&server) == 2 && open.is_some_and(|l| l.status == MetaStatus::Ready)
    });
    type_slowly(&mut t, "l");
    // The tree's reload drops them.
    t.key(KeyCode::Char('2'), KeyModifiers::ALT);
    t.select_tree_row("mongo");
    t.plain(KeyCode::Char('R'));
    t.pump_until("the names again", TIMEOUT, |a| {
        count(&server, &tables("test")) == 3 && loaded(a, &mongo_key(), "test")
    });
    focus_editor(&mut t);
    assert_eq!(samples(&server), 2);
    retype(&mut t, filter);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    assert_eq!(samples(&server), 3);
}

#[test]
fn the_tree_and_completion_share_the_fields() {
    let host = "fake://the_tree_and_completion_share_the_fields";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    // Sampled by the tree first.
    expand_test(&mut t);
    expand(&mut t, "pedidos");
    t.pump_until("the tree's fields", TIMEOUT, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    focus_editor(&mut t);
    retype(&mut t, "db.pedidos.find({c");
    assert_eq!(labels(&t)[0], "cliente");
    // Then by completion.
    retype(&mut t, "db.clientes.find({n");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "nome"));
    expand(&mut t, "clientes");
    let folders = |a: &App| {
        let rows = a.db_tree_rows();
        rows.iter()
            .filter(|r| r.label == tr(Msg::FolderFields))
            .count()
    };
    assert_eq!(folders(&t.app), 2, "open at once");
    t.pump_for(Duration::from_millis(50));
    assert_eq!(count(&server, &sample("pedidos")), 1);
    assert_eq!(count(&server, &sample("clientes")), 1);
}

/// A collection opened in the tree while completion samples it waits for that sample.
#[test]
fn the_tree_joins_a_sample_on_its_way() {
    let host = "fake://the_tree_joins_a_sample_on_its_way";
    let (mut t, server, hold) = held_fields_tab(host);
    expand_test(&mut t);
    focus_editor(&mut t);
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    expand(&mut t, "pedidos");
    release_until(&mut t, &hold, |a| {
        a.db_tree_rows()
            .iter()
            .any(|r| r.label == tr(Msg::FolderFields))
    });
    hold.notify_one();
    t.pump_for(Duration::from_millis(50));
    assert_eq!(samples(&server), 1);
}

/// Two connections never share fields, also with equal names of database and collection.
#[test]
fn connections_do_not_share_fields() {
    let hosts = ["f1", "f2"].map(|c| format!("fake://connections_do_not_share_fields_{c}"));
    let servers = [("um", 0), ("dois", 1)].map(|(field, i): (&str, usize)| {
        let behaviour = FakeBehaviour::new(&hosts[i]);
        let behaviour = behaviour.columns("test", "pedidos", &[(field, "int")]);
        register_fake(DriverKind::Mongodb, behaviour)
    });
    let second = mongo_toml(&hosts[1]).replace("f1", "f2");
    let second = second.replace("\"mongo\"", "\"outra\"");
    let session = "version = 1\nactive = 0\n\
         [panels]\nfiles = false\ndatabases = false\nbottom = \"output\"\nfullscreen = false\n\
         [[tabs]]\nkey = \"s1\"\ntitle = \"console-1\"\nconnection = \"f1\"\ntext = \"\"\n\
         [[tabs]]\nkey = \"s2\"\ntitle = \"console-2\"\nconnection = \"f2\"\ntext = \"\"\n";
    let toml = format!("{}{second}", mongo_toml(&hosts[0]));
    let mut t = TestApp::with_connections_toml(&toml).restart(|p| {
        std::fs::write(p.data_dir.join("session.toml"), session).unwrap();
    });
    for (i, field) in ["um", "dois"].into_iter().enumerate() {
        let key = MetaKey::new(["f1", "f2"][i], None);
        t.pump_until("the names", TIMEOUT, |a| loaded(a, &key, "test"));
        type_slowly(&mut t, "db.pedidos.distinct('");
        t.pump_until("the fields", TIMEOUT, |a| labels_of(a) == [field]);
        assert_eq!(samples(&servers[i]), 1);
        t.key(KeyCode::PageDown, KeyModifiers::CONTROL);
    }
    assert_eq!(samples(&servers[0]), 1);
}

/// Nothing is sampled while the tab's session is connecting, nor once it was lost, until one
/// connects again.
#[test]
fn a_tab_without_its_connection_samples_nothing() {
    let host = "fake://a_tab_without_its_connection_samples_nothing";
    let hold = Arc::new(Notify::new());
    let lose = FakeExec::Fail(DbError::ConnectionLost("eof".into()));
    let behaviour = fields_behaviour(host)
        .hold(hold.clone())
        .respond("db.cair()", lose);
    let server = register_fake(DriverKind::Mongodb, behaviour);
    let mut t = mongo_tab(host, Some("test"));
    release_until(&mut t, &hold, |a| loaded(a, &mongo_key(), "test"));
    let quiet = |t: &mut TestApp, when: &str, says: MetaStatus| {
        for asks in ["c", "co"] {
            retype(t, &format!("db.pedidos.find({{{asks}"));
            ctrl_space(t);
            t.pump_for(Duration::from_millis(30));
            assert!(has(&t.app, "$comment"), "{when}: the operators show");
            assert_eq!(status(t), Some(says), "{when}");
            assert_eq!(samples(&server), 0, "{when}");
        }
        ctrl(t, 'a');
        t.plain(KeyCode::Delete);
    };
    run_text(&mut t, "db.cair()");
    assert!(t.app.tabs().active().connecting);
    quiet(&mut t, "connecting", MetaStatus::Loading);
    release_until(&mut t, &hold, |a| a.tabs().active().session.is_none());
    quiet(&mut t, "lost", MetaStatus::Failed);
    // An open list that says it loads gets the fields once the session connects.
    run_text(&mut t, "db.x.find()");
    retype(&mut t, "db.pedidos.find({c");
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    release_until(&mut t, &hold, |a| has(a, "cliente"));
    assert_eq!(samples(&server), 1);
}

/// A sample dropped with the worker of a connection no tab is on is as if never asked.
#[test]
fn a_sample_dropped_with_its_worker_is_forgotten() {
    let host = "fake://a_sample_dropped_with_its_worker_is_forgotten";
    let (mut t, server, _hold) = held_fields_tab(host);
    let state = |a: &App| {
        let cache = a.metadata();
        cache.detail_state(&mongo_key(), "test", "pedidos").cloned()
    };
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    assert_eq!(state(&t.app), Some(LoadState::Pending));
    close_tab(&mut t);
    assert_eq!(t.app.metadata_session(&mongo_key()), None);
    assert_eq!(state(&t.app), None);
}

/// A sample lost with its connection fails, and is asked again once the tab connects.
#[test]
fn a_sample_lost_with_its_connection_loads_once_the_tab_connects() {
    let host = "fake://a_sample_lost_with_its_connection_loads_once_the_tab_connects";
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    let lost = DbError::ConnectionLost("eof".into());
    register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, lost),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the loss", TIMEOUT, |a| {
        a.metadata_session(&mongo_key()).is_none()
    });
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    assert!(t.app.modal().is_none());
    ctrl(&mut t, 'a');
    t.plain(KeyCode::Delete);
    run_text(&mut t, "db.pedidos.countDocuments()");
    t.pump_until("the run", TIMEOUT, |a| {
        let tab = a.tabs().active();
        tab.session.is_some() && !tab.connecting && tab.running.is_none()
    });
    retype(&mut t, "db.pedidos.find({c");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
}

/// Loses the metadata worker of [`mongo_key`], as a dropped connection does.
fn lose_worker(t: &mut TestApp) {
    let id = t.app.metadata_session(&mongo_key()).expect("a worker");
    let lost = SessionEvent::Disconnected {
        error: DbError::ConnectionLost("eof".into()),
        tx_lost: false,
    };
    t.send(AppEvent::Session(id, lost));
    assert_eq!(t.app.metadata_session(&mongo_key()), None);
}

/// In a tab that has run nothing, a sample lost with the metadata worker stays failed until
/// `Ctrl+Space` asks for it, which starts another worker; typing starts none, and says so.
#[test]
fn ctrl_space_recovers_a_lost_sample_in_a_tab_that_ran_nothing() {
    let host = "fake://ctrl_space_recovers_a_lost_sample_in_a_tab_that_ran_nothing";
    let docs = |field: &str| vec![bson::doc! {"_id": 1, field: "a"}];
    let lost = DbError::ConnectionLost("eof".into());
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs("cliente"))
            .collection("test", "clientes", docs("nome"))
            .fail_batch("test", "pedidos", 1, lost),
    );
    let asked = |coll: &str| {
        let op = format!("aggregate test.{coll}");
        server.ops().iter().filter(|o| **o == op).count()
    };
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the loss", TIMEOUT, |a| {
        a.metadata_session(&mongo_key()).is_none()
    });
    for _ in 0..2 {
        // One never asked for has no fields to show for another reason.
        retype(&mut t, "db.clientes.find({n");
        assert_eq!(status(&t), Some(MetaStatus::NeedsLogin));
        assert!(has(&t.app, "$nor"));
        retype(&mut t, "db.pedidos.find({c");
        assert_eq!(status(&t), Some(MetaStatus::Failed));
        t.pump_for(Duration::from_millis(30));
        assert_eq!(t.app.metadata_session(&mongo_key()), None, "typing");
    }
    assert_eq!((asked("pedidos"), asked("clientes")), (1, 0));
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!((asked("pedidos"), asked("clientes")), (2, 0));
    // With a worker connected again, typing samples.
    retype(&mut t, "db.clientes.find({n");
    t.pump_until("the other fields", TIMEOUT, |a| has(a, "nome"));
}

/// The `Ctrl+Space` that finds no worker may need a password (here, another one than before):
/// the dialog's answer goes on with the sample.
#[test]
fn ctrl_space_goes_on_with_the_sample_after_the_password() {
    let host = "fake://ctrl_space_goes_on_with_the_sample_after_the_password";
    let behaviour = |password: &str| fields_behaviour(host).password(password);
    let answer = |t: &mut TestApp, password: &str| {
        t.pump_until("the password dialog", TIMEOUT, |a| {
            matches!(a.modal(), Some(Modal::Password { .. }))
        });
        t.type_str(password);
        t.plain(KeyCode::Enter);
    };
    let _first = register_fake(DriverKind::Mongodb, behaviour("old"));
    let toml = mongo_toml(host).replace("\"none\"", "\"ask\"");
    let mut t = mongo_tab_on(&toml, Some("test"));
    let tab = t.app.tabs().active().id;
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    answer(&mut t, "old");
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    lose_worker(&mut t);
    let server = register_fake(DriverKind::Mongodb, behaviour("new"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    answer(&mut t, "new");
    let sampled = |a: &App| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    };
    t.pump_until("the fields", TIMEOUT, sampled);
    assert_eq!((server.connections(), samples(&server)), (1, 1));
}

/// The sample that goes on after the password is the one that was asked for, wherever the cursor
/// went before the dialog came up: nobody asked for the documents of another collection.
#[test]
fn the_password_goes_on_with_the_collection_that_was_asked_for() {
    let host = "fake://the_password_goes_on_with_the_collection_that_was_asked_for";
    let behaviour = |password: &str| fields_behaviour(host).password(password);
    let answer = |t: &mut TestApp, password: &str| {
        t.pump_until("the password dialog", TIMEOUT, |a| {
            matches!(a.modal(), Some(Modal::Password { .. }))
        });
        t.type_str(password);
        t.plain(KeyCode::Enter);
    };
    let _first = register_fake(DriverKind::Mongodb, behaviour("old"));
    let toml = mongo_toml(host).replace("\"none\"", "\"ask\"");
    let mut t = mongo_tab_on(&toml, Some("test"));
    let tab = t.app.tabs().active().id;
    t.app.ensure_completion_metadata(tab, Trigger::Explicit);
    answer(&mut t, "old");
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    lose_worker(&mut t);
    let server = register_fake(DriverKind::Mongodb, behaviour("new"));
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    retype(&mut t, "db.clientes.find({");
    answer(&mut t, "new");
    let sampled = |a: &App, coll: &str| a.metadata().table(&mongo_key(), "test", coll).is_some();
    t.pump_until("the fields", TIMEOUT, |a| {
        sampled(a, "pedidos") || sampled(a, "clientes")
    });
    t.pump_for(Duration::from_millis(50));
    let both = ["pedidos", "clientes"].map(|coll| sampled(&t.app, coll));
    assert_eq!((both, samples(&server)), ([true, false], 1));
}

/// A list that failed and loads again once a worker connects does not send again the sample
/// that worker has.
#[test]
fn a_list_loaded_again_does_not_repeat_a_sample() {
    let host = "fake://a_list_loaded_again_does_not_repeat_a_sample";
    let docs = || vec![bson::doc! {"_id": 1, "campo": "a"}];
    let lost = DbError::ConnectionLost("eof".into());
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs())
            .collection("test", "clientes", docs())
            .collection("loja", "itens", docs())
            .fail_batch("test", "pedidos", 1, lost),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    // The worker is lost with the list of `loja` on its way too.
    type_slowly(&mut t, "db.pedidos.find({c");
    retype(&mut t, "db.getSiblingDB('loja').i");
    assert_eq!(
        state(&t.app, &mongo_key(), "loja"),
        Some(LoadState::Pending)
    );
    t.pump_until("the loss", TIMEOUT, |a| {
        matches!(state(a, &mongo_key(), "loja"), Some(LoadState::Failed(_)))
    });
    retype(&mut t, "db.clientes.find({c");
    ctrl_space(&mut t);
    t.pump_until("the fields and the list", TIMEOUT, |a| {
        has(a, "campo") && loaded(a, &mongo_key(), "loja") && loaded(a, &mongo_key(), "test")
    });
    t.pump_for(Duration::from_millis(50));
    let ops = server.ops();
    let asked = ops.iter().filter(|o| *o == "aggregate test.clientes");
    assert_eq!(asked.count(), 1, "{ops:?}");
}

/// The tree joins a sample on its way, also when the lists started a new generation since.
#[test]
fn the_tree_joins_a_sample_after_the_lists_load_again() {
    let host = "fake://the_tree_joins_a_sample_after_the_lists_load_again";
    let (mut t, server, hold) = held_fields_tab(host);
    expand(&mut t, "mongo");
    release_until(&mut t, &hold, |a| {
        a.db_tree_rows().iter().any(|r| r.label == "test")
    });
    expand(&mut t, "test");
    release_until(&mut t, &hold, |a| {
        a.db_tree_rows().iter().any(|r| r.label == "pedidos")
    });
    focus_editor(&mut t);
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    // The server refuses another list, which `Ctrl+Space` loads again.
    retype(&mut t, "db.getSiblingDB('loja').i");
    let generation = t.app.metadata().generation(&mongo_key());
    let refused = SessionEvent::Metadata {
        generation,
        request: MetadataRequest::Tables {
            schema: "loja".into(),
        },
        result: Err(DbError::Query {
            message: "not authorized".into(),
            position: None,
        }),
    };
    let id = t.app.metadata_session(&mongo_key()).expect("a worker");
    t.send(AppEvent::Session(id, refused));
    ctrl_space(&mut t);
    assert!(t.app.metadata().generation(&mongo_key()) > generation);
    expand(&mut t, "pedidos");
    release_until(&mut t, &hold, |a| {
        let sampled = a
            .metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some();
        sampled && loaded(a, &mongo_key(), "loja") && loaded(a, &mongo_key(), "test")
    });
    for _ in 0..5 {
        hold.notify_one();
        t.pump_for(Duration::from_millis(10));
    }
    assert_eq!(samples(&server), 1);
    let rows = t.app.db_tree_rows();
    let folder = tr(Msg::FolderFields);
    assert!(rows.iter().any(|r| r.label == folder), "the tree has them");
}

/// A sample on its way when a DDL statement ends may be out of date: it is asked again.
#[test]
fn ddl_asks_again_for_a_sample_on_its_way() {
    let host = "fake://ddl_asks_again_for_a_sample_on_its_way";
    let ddl = "db.pedidos.drop()";
    let hold = Arc::new(Notify::new());
    let behaviour = fields_behaviour(host).meta_hold(hold.clone());
    let server = register_fake(DriverKind::Mongodb, behaviour.respond(ddl, FakeExec::Ddl));
    let mut t = mongo_tab(host, Some("test"));
    release_until(&mut t, &hold, |a| loaded(a, &mongo_key(), "test"));
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the sample asked", TIMEOUT, |_| samples(&server) == 1);
    run_text(&mut t, ddl);
    t.pump_until("the run", TIMEOUT, |a| ok_entries(a, ddl) == 1);
    release_until(&mut t, &hold, |a| {
        samples(&server) == 2 && loaded(a, &mongo_key(), "test")
    });
}

/// Picking a connection, in any tab, does not ask again for a sample the server refused.
#[test]
fn a_pick_does_not_ask_a_refused_sample_again() {
    let host = "fake://a_pick_does_not_ask_a_refused_sample_again";
    let denied = DbError::Query {
        message: "not authorized on test".into(),
        position: None,
    };
    let docs = vec![bson::doc! {"_id": 1, "cliente": "a"}];
    let server = register_fake_docs(
        FakeDocs::new(host)
            .collection("test", "pedidos", docs)
            .fail_batch("test", "pedidos", 1, denied),
    );
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| loaded(a, &mongo_key(), "test"));
    type_slowly(&mut t, "db.pedidos.find({c");
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    ctrl(&mut t, 't');
    pick_first(&mut t);
    type_slowly(&mut t, "db.pedidos.find({c");
    assert_eq!(status(&t), Some(MetaStatus::Failed));
    t.pump_for(Duration::from_millis(50));
    let ops = server.ops();
    let asked = ops.iter().filter(|o| *o == "aggregate test.pedidos");
    assert_eq!(asked.count(), 1);
}

/// `$` and an opening quote ask for the list inside the arguments of a call, and keep it open.
#[test]
fn dollar_and_a_quote_open_the_list_inside_arguments() {
    let host = "fake://dollar_and_a_quote_open_the_list_inside_arguments";
    let (mut t, _server) = fields_tab(host, fields_behaviour(host));
    t.type_str("db.pedidos.find({c");
    t.app.poll_timers(later());
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    let opens = |t: &mut TestApp, before: &str, key: char| {
        ctrl(t, 'a');
        t.plain(KeyCode::Delete);
        t.type_str(before);
        t.plain(KeyCode::Esc);
        t.app.poll_timers(later());
        assert!(list(t).is_none(), "{before:?}");
        t.plain(KeyCode::Char(key));
        t.app.poll_timers(later());
        labels(t).first().cloned()
    };
    for (before, key, first) in [
        ("db.pedidos.find({", '$', Some("$or")),
        ("db.pedidos.find({", '"', Some("_id")),
        ("db.pedidos.find({", '\'', Some("_id")),
        ("db.pedidos.aggregate([{", '$', Some("$out")),
        ("db.pedidos.aggregate([{$unwind: \"", '$', Some("$_id")),
        ("db.getCollection(", '"', Some("clientes")),
        // A closing quote, a value, and outside the arguments.
        ("db.pedidos.find({\"cliente", '"', None),
        ("db.pedidos.find({a: ", '"', None),
        ("db.", '$', None),
        ("print(", '"', None),
        ("db.pedidos.find({a: 1})", '"', None),
        // Neither asks for it anywhere, as in SQL.
        ("db.pedidos.find(", '{', None),
        ("db.pedidos.find({a: 1", ',', None),
    ] {
        assert_eq!(
            opens(&mut t, before, key).as_deref(),
            first,
            "{before:?} {key}"
        );
    }
    // An open list goes on while its context fits.
    retype(&mut t, "");
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    for (key, first) in [('"', "_id"), ('t', "total"), ('o', "total")] {
        t.plain(KeyCode::Char(key));
        assert_eq!(labels(&t).first().map(String::as_str), Some(first), "{key}");
    }
    t.plain(KeyCode::Char('"'));
    assert!(list(&t).is_none(), "the string is closed");
    retype(&mut t, "");
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.plain(KeyCode::Char('$'));
    assert!(labels(&t).iter().all(|l| l.starts_with('$')));
    t.plain(KeyCode::Char('o'));
    assert_eq!(selected_label(&t).as_deref(), Some("$or"));
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "db.pedidos.find({$or");
}

#[test]
fn mongo_field_popup_80x24() {
    let host = "fake://mongo_field_popup_80x24";
    let fields = [
        ("_id", "objectId"),
        ("cliente", "string"),
        ("endereco.cidade", "string"),
        ("itens[].sku", "string"),
        ("total", "mixed"),
    ];
    let behaviour = FakeBehaviour::new(host).columns("test", "pedidos", &fields);
    let (mut t, _server) = fields_tab(host, behaviour);
    t.type_str("db.pedidos.find({");
    ctrl_space(&mut t);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    // Opened again with the fields there, the first item is the first field.
    ctrl_space(&mut t);
    let screen = t.screen_sized(80, 24);
    insta::assert_snapshot!(screen);
}
