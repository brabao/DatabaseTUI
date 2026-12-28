//! The completion list inside a `SELECT` of a MongoDB tab: what it offers, and when the fields
//! are sampled.

mod common;

use std::time::Duration;

use common::app::{TestApp, TIMEOUT};
use common::completion::{
    count, ctrl, ctrl_space, fields_behaviour, fields_tab, has, held_fields_tab, labels, later,
    list, mongo_key, mongo_tab, release_until, retype, sample, samples, selected_label, status,
    tables, text, type_slowly, warnings_about,
};
use crossterm::event::{Event, KeyCode, KeyModifiers};
use databasetui::app::event::AppEvent;
use databasetui::db::testing::{register_fake_docs, FakeDocs, FakeServer};
use databasetui::db::DbError;
use databasetui::metadata::LoadState;
use databasetui::sql::complete::{ItemKind, MetaStatus};

/// Pastes `src` over the text and puts the cursor at its `|`.
fn place(t: &mut TestApp, src: &str) {
    let at = src.find('|').expect("the cursor is a |");
    ctrl(t, 'a');
    t.plain(KeyCode::Delete);
    t.send(AppEvent::Input(Event::Paste(src.replacen('|', "", 1))));
    for _ in src[at + 1..].chars() {
        t.plain(KeyCode::Left);
    }
}

/// The list that `Ctrl+Space` opens at the `|` of `src`, once the fields came.
fn asked(t: &mut TestApp, src: &str) -> Vec<String> {
    place(t, src);
    ctrl_space(t);
    t.pump_until("the metadata", TIMEOUT, |a| {
        let list = a.tabs().active().completion.as_ref();
        list.is_none_or(|l| l.status != MetaStatus::Loading)
    });
    labels(t)
}

/// The labels of the columns in the open list.
fn columns(t: &TestApp) -> Vec<String> {
    let items = list(t).map(|l| l.items.clone()).unwrap_or_default();
    let columns = items.into_iter().filter(|i| i.kind == ItemKind::Column);
    columns.map(|i| i.label).collect()
}

fn shop(host: &str) -> (TestApp, FakeServer) {
    let fields = [
        ("_id", "objectId"),
        ("endereco.cidade", "string"),
        ("endereco.rua nova", "string"),
        ("itens[].sku", "string"),
    ];
    let logs = [("nivel", "string")];
    let behaviour = fields_behaviour(host)
        .columns("test", "envios", &fields)
        .columns("test", "app.logs", &logs)
        .schemas(&["test", "app"]);
    fields_tab(host, behaviour)
}

#[test]
fn collections_come_after_from_and_join() {
    let host = "fake://collections_come_after_from_and_join";
    let (mut t, server) = shop(host);
    let all = ["app.logs", "clientes", "envios", "pedidos"];
    for src in [
        "SELECT * FROM |",
        "SELECT * FROM pedidos p JOIN |",
        "db.pedidos.find({a: 1})\nSELECT *\nFROM |\n\ndb.clientes.find()",
        "SELECT * FROM pedidos;SELECT * FROM |;",
    ] {
        assert_eq!(asked(&mut t, src), all, "{src}");
    }
    retype(&mut t, "SELECT * FROM ped");
    assert_eq!(labels(&t), ["pedidos"]);
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "SELECT * FROM pedidos");
    // `app` is the start of a name, and no database: its collections are not asked for.
    retype(&mut t, "SELECT * FROM app.");
    assert_eq!(labels(&t), ["logs"]);
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "SELECT * FROM app.logs");
    type_slowly(&mut t, " l WHERE l.");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "nivel"));
    t.pump_for(Duration::from_millis(30));
    assert_eq!(count(&server, &tables("app")), 0);
    assert_eq!(count(&server, &sample("app.logs")), 1);
}

/// The sample of a collection is asked for once, by whichever statement of the tab needs it
/// first, and never of one that is not listed.
#[test]
fn each_collection_is_sampled_once() {
    let host = "fake://each_collection_is_sampled_once";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    for unlisted in [
        "SELECT x FROM pedido WHERE c",
        "SELECT x FROM Pedidos WHERE c",
        "SELECT x FROM outro.pedidos WHERE c",
        // Listed, where no field goes.
        "SELECT x FROM pedidos p",
        "SELECT x FROM pedidos p JOIN cli",
        "SELECT x FROM pedidos LIMIT c",
    ] {
        retype(&mut t, unlisted);
        ctrl_space(&mut t);
        t.pump_for(Duration::from_millis(20));
        assert_eq!(samples(&server), 0, "{unlisted}");
    }
    // Pasted, as the name before the cursor would ask for them once typed.
    for src in [
        "SELECT x FROM pedidos WHERE x = 'c|'",
        "SELECT x FROM pedidos p JOIN nada n ON n.|",
    ] {
        asked(&mut t, src);
        assert_eq!(samples(&server), 0, "{src}");
    }
    retype(&mut t, "SELECT x FROM pedidos WHERE c");
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    let item = list(&t).unwrap().items[0].clone();
    assert_eq!(
        (item.label.as_str(), item.detail.as_str()),
        ("cliente", "string · pedidos")
    );
    // The same collection in JavaScript, and in another statement.
    retype(&mut t, "db.pedidos.find({to");
    assert_eq!(labels(&t), ["total"]);
    asked(&mut t, "SELECT |\nFROM pedidos p\n\ndb.pedidos.find()");
    assert_eq!(columns(&t), ["_id", "cliente", "total"]);
    assert_eq!(samples(&server), 1);
    // After `c.` only the sample of `clientes` is needed.
    asked(&mut t, "SELECT x FROM pedidos p JOIN clientes c ON c.|");
    assert_eq!(columns(&t), ["_id", "nome"]);
    assert_eq!(samples(&server), 2);
    retype(&mut t, "db.clientes.find({n");
    assert_eq!(labels(&t)[0], "nome");
    assert_eq!(count(&server, &sample("pedidos")), 1);
    assert_eq!(count(&server, &sample("clientes")), 1);
}

#[test]
fn a_join_samples_both_collections() {
    let host = "fake://a_join_samples_both_collections";
    let (mut t, server) = fields_tab(host, fields_behaviour(host));
    let join = "FROM pedidos p JOIN clientes c ON p.cliente = c._id";
    asked(&mut t, &format!("SELECT | {join}"));
    assert_eq!(samples(&server), 2);
    assert_eq!(columns(&t), ["_id", "_id", "cliente", "nome", "total"]);
    let kinds: Vec<_> = list(&t).unwrap().items.iter().map(|i| i.kind).collect();
    assert!(!kinds.contains(&ItemKind::Join) && !kinds.contains(&ItemKind::Snippet));
    asked(&mut t, &format!("SELECT nom| {join}"));
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), format!("SELECT c.nome {join}"));
}

/// `Tab` takes the rest of a path, and `Enter` what is before the cursor.
#[test]
fn a_path_is_inserted_with_the_quotes_it_needs() {
    let host = "fake://a_path_is_inserted_with_the_quotes_it_needs";
    let (mut t, _server) = shop(host);
    for (src, label, key, result) in [
        (
            "SELECT rua| FROM envios",
            "endereco.rua nova",
            KeyCode::Enter,
            "SELECT endereco.\"rua nova\" FROM envios",
        ),
        (
            "SELECT endereco.ci| FROM envios",
            "cidade",
            KeyCode::Enter,
            "SELECT endereco.cidade FROM envios",
        ),
        (
            "SELECT sku| FROM envios",
            "itens.sku",
            KeyCode::Enter,
            "SELECT itens.sku FROM envios",
        ),
        (
            "SELECT cid|a.b FROM envios",
            "endereco.cidade",
            KeyCode::Tab,
            "SELECT endereco.cidade FROM envios",
        ),
        (
            "SELECT \"endereco\".\"ci|d\" FROM envios",
            "cidade",
            KeyCode::Enter,
            "SELECT \"endereco\".\"cidade\" FROM envios",
        ),
        // An alias keeps the path after it.
        (
            "SELECT e|.x FROM envios e",
            "e",
            KeyCode::Tab,
            "SELECT e.x FROM envios e",
        ),
    ] {
        let shown = asked(&mut t, src);
        let at = shown.iter().position(|l| l == label);
        let at = at.unwrap_or_else(|| panic!("{src}: no {label} in {shown:?}"));
        for _ in 0..at {
            t.plain(KeyCode::Down);
        }
        t.plain(key);
        assert_eq!(text(&t), result, "{src}");
    }
}

/// The words of a `SELECT` are offered with nothing typed after it, and JavaScript is
/// completed as if there was none.
#[test]
fn the_statement_of_the_cursor_says_the_language() {
    let host = "fake://the_statement_of_the_cursor_says_the_language";
    let (mut t, _server) = fields_tab(host, fields_behaviour(host));
    for src in [
        "SELECT |",
        "db.pedidos.find()\n\nselect |",
        "SELECT |\n\ndb.a.find()",
    ] {
        let shown = asked(&mut t, src);
        for label in ["count", "DISTINCT", "CASE"] {
            assert!(shown.iter().any(|l| l == label), "{src}: {label}");
        }
        assert!(
            !shown.iter().any(|l| l == "db" || l == "ObjectId()"),
            "{src}"
        );
    }
    let alone = |t: &mut TestApp, src: &str| asked(t, src);
    for js in [
        "db.|",
        "db.pedidos.|",
        "d|",
        "db.pedidos.find({|",
        "select = d|",
        "select |= 1",
    ] {
        let expected = alone(&mut t, js);
        for (before, after) in [
            ("SELECT total FROM pedidos;", ""),
            ("SELECT total FROM pedidos\n\n", "\n"),
            ("", "\n\nSELECT total FROM pedidos"),
        ] {
            let src = format!("{before}{js}{after}");
            assert_eq!(asked(&mut t, &src), expected, "{src}");
        }
    }
    // `Tab` expands no snippet in a tab of MongoDB, nor in its SQL.
    place(&mut t, "SELECT * FROM pedidos ord|");
    t.plain(KeyCode::Tab);
    assert!(
        text(&t).starts_with("SELECT * FROM pedidos ord "),
        "{}",
        text(&t)
    );
}

#[test]
fn the_words_show_while_the_fields_load() {
    let host = "fake://the_words_show_while_the_fields_load";
    let (mut t, server, hold) = held_fields_tab(host);
    place(
        &mut t,
        "SELECT | FROM pedidos p JOIN clientes c ON p.a = c.b",
    );
    ctrl_space(&mut t);
    assert_eq!(status(&t), Some(MetaStatus::Loading));
    // The item on the screen stays selected when the fields come above it.
    t.plain(KeyCode::Down);
    t.plain(KeyCode::Down);
    let chosen = selected_label(&t);
    release_until(&mut t, &hold, |a| has(a, "cliente") && has(a, "nome"));
    assert_eq!(selected_label(&t), chosen);
    assert_eq!(status(&t), Some(MetaStatus::Ready));
    assert_eq!(samples(&server), 2);
}

/// With nothing but fields to offer, the list opens when they come.
#[test]
fn the_list_opens_when_the_fields_come() {
    let host = "fake://the_list_opens_when_the_fields_come";
    let (mut t, _server, hold) = held_fields_tab(host);
    type_slowly(&mut t, "SELECT x FROM pedidos p WHERE p.cl");
    assert!(list(&t).is_none(), "{:?}", labels(&t));
    release_until(&mut t, &hold, |a| {
        a.metadata()
            .table(&mongo_key(), "test", "pedidos")
            .is_some()
    });
    assert_eq!(labels(&t), ["cliente"]);
}

#[test]
fn a_failed_sample_is_asked_again_by_ctrl_space_only() {
    let host = "fake://select_a_failed_sample_is_asked_again_by_ctrl_space_only";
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
    let asked = || {
        let ops = server.ops();
        ops.iter()
            .filter(|o| *o == "aggregate test.pedidos")
            .count()
    };
    let mut t = mongo_tab(host, Some("test"));
    t.pump_until("the names", TIMEOUT, |a| {
        a.metadata().schema_state(&mongo_key(), "test") == Some(&LoadState::Loaded)
    });
    t.type_str("SELECT x FROM pedidos WHERE ");
    ctrl_space(&mut t);
    t.pump_until("the failure", TIMEOUT, |a| {
        let open = a.tabs().active().completion.as_ref();
        open.is_some_and(|l| l.status == MetaStatus::Failed)
    });
    assert!(has(&t.app, "count"), "the functions show");
    t.pump_until("the notice", TIMEOUT, |a| {
        warnings_about(a, "test.pedidos") == 1
    });
    assert_eq!(asked(), 1);
    type_slowly(&mut t, "co");
    t.pump_for(Duration::from_millis(30));
    assert_eq!((asked(), status(&t)), (1, Some(MetaStatus::Failed)));
    ctrl_space(&mut t);
    t.pump_until("asked again", TIMEOUT, |_| asked() == 2);
}

/// The selection counts as if it was already typed over, as in a tab of SQL.
#[test]
fn a_selection_is_as_if_typed_over() {
    let host = "fake://a_selection_is_as_if_typed_over";
    let (mut t, _server) = fields_tab(host, fields_behaviour(host));
    place(&mut t, "SELECT xx| FROM pedidos");
    t.key(KeyCode::Left, KeyModifiers::SHIFT);
    t.key(KeyCode::Left, KeyModifiers::SHIFT);
    ctrl_space(&mut t);
    t.pump_until("the fields", TIMEOUT, |a| has(a, "cliente"));
    ctrl_space(&mut t);
    assert_eq!(columns(&t)[0], "_id");
    t.app.poll_timers(later());
    t.plain(KeyCode::Enter);
    assert_eq!(text(&t), "SELECT _id FROM pedidos");
}

#[test]
fn select_popup_80x24() {
    let host = "fake://select_popup_80x24";
    let (mut t, _server) = shop(host);
    let join = "FROM envios e JOIN clientes c ON e.cliente = c._id";
    asked(&mut t, &format!("SELECT | {join}"));
    // Again, for the first item: the one selected before the fields came stayed so.
    asked(&mut t, &format!("SELECT | {join}"));
    insta::assert_snapshot!(t.screen_sized(80, 24));
}
