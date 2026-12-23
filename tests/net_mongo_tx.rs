//! The transactions of the TUI and of the AI agent on the MongoDB servers of `compose.yaml`:
//! what F7 and F8 do, what happens when the server ends one by itself, and what the agent's
//! session may do outside its own. What the agent's model is told of each write is compared
//! with what is in the collection. All but one test need `mongo80-rs`, the replica set.
//! Skipped unless `DBTUI_IT=1` (run `scripts/it.sh mongo60 mongo80 mongo80-rs`).

mod common;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use bson::{doc, DateTime, Document};
use databasetui::ai::conversation::TX_ROLLED_BACK;
use databasetui::ai::fates::{fates, Cause, End, Waiting};
use databasetui::db::journal::{StatementWrites, TxFate};
use databasetui::db::types::*;
use databasetui::db::worker::*;
use databasetui::db::{open_agent_session, DbError, Session};
use databasetui::i18n::{tr, trf, Msg};
use mongodb::options::IndexOptions;
use mongodb::IndexModel;

use common::mongo::{
    assert_no_transaction_left, client, docs, ids, long_life, open_transactions, seed, targets,
    LostAnswer, Scratch, ShortLife, DB,
};
use common::mongo_session::*;
use common::net::{config, ctx, Target, MONGO_RS};

/// The worker of an editor tab in manual mode.
struct Tab {
    worker: SessionHandle,
    events: Events,
    runs: u64,
}

impl Tab {
    /// One on `t`, before its first event.
    fn open(t: &Target) -> Tab {
        Tab::with(SessionSpec {
            config: config(t),
            database: None,
            ctx: attended(),
            timeout: CONNECT,
            mode: TxMode::Manual,
            read_only: false,
            agent: false,
        })
    }

    fn with(spec: SessionSpec) -> Tab {
        let (tx, events) = mpsc::channel();
        let worker = spawn_session(&tokio::runtime::Handle::current(), 1, spec, tx);
        Tab {
            worker,
            events,
            runs: 0,
        }
    }

    /// The events until one that `stop` matches.
    fn until(&self, stop: impl FnMut(&SessionEvent) -> bool) -> Vec<SessionEvent> {
        collect_until(&self.events, stop, Duration::from_secs(30))
    }

    /// The events until it is connected and says what its transaction is.
    fn connected(&self) -> Vec<SessionEvent> {
        self.until(|e| matches!(e, SessionEvent::TxState { .. }))
    }

    /// Runs `js`, and gives the number of the run.
    fn send(&mut self, js: &str) -> u64 {
        self.runs += 1;
        self.worker.send(SessionCommand::Execute {
            run_id: self.runs,
            statements: vec![js.to_owned()],
        });
        self.runs
    }

    /// Runs `js`, which works, and gives its events up to the last one.
    fn run(&mut self, js: &str) -> Vec<SessionEvent> {
        self.send(js);
        let events = self.until(ends);
        let last = events.last().unwrap();
        assert!(
            matches!(last, SessionEvent::Done { .. }),
            "{js}: {events:?}"
        );
        events
    }

    /// Waits for the news that its transaction is now `state`; nothing says otherwise before.
    fn is_now(&self, state: TxState) {
        let events = self.connected();
        let last = events.last().unwrap();
        assert!(
            matches!(last, SessionEvent::TxState { state: is, mode: TxMode::Manual } if *is == state),
            "{events:?}"
        );
    }

    /// Commits or rolls back, and gives the answer.
    fn end(&self, how: SessionCommand) -> Result<(), DbError> {
        self.worker.send(how);
        answer(&self.until(|e| matches!(e, SessionEvent::TxDone { .. })))
    }
}

/// Whether `event` ends a statement.
fn ends(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::Done { .. } | SessionEvent::Failed { .. }
    )
}

/// The answer to a transaction command, the last of `events`.
fn answer(events: &[SessionEvent]) -> Result<(), DbError> {
    match events.last() {
        Some(SessionEvent::TxDone { result, .. }) => result.clone(),
        other => panic!("not an answer: {other:?}"),
    }
}

/// The error of a statement or of a commit that says `msg` and nothing else.
fn says(msg: Msg) -> DbError {
    DbError::Query {
        message: tr(msg).to_owned(),
        position: None,
    }
}

/// A read opens no transaction, a write does, and what it wrote is there for others only after
/// the commit, or never after a rollback.
#[tokio::test(flavor = "multi_thread")]
async fn tui_transaction_commits_and_rolls_back() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "tui_tx");
    let name = scratch.name();
    seed(&t, DB, name, vec![doc! {"_id": 1}]).await;
    let mut tab = Tab::open(&t);
    let connected = tab.connected();
    let [SessionEvent::Connected {
        manual_tx,
        tx_limit,
        ..
    }, SessionEvent::TxState { state, mode }] = &connected[..]
    else {
        panic!("{connected:?}");
    };
    assert_eq!((*state, *mode), (TxState::Idle, TxMode::Manual));
    // What the server says of itself.
    assert_eq!(*manual_tx, Some(true));
    assert_eq!(*tx_limit, Some(Duration::from_secs(60)));

    // The next change of the transaction is the one of the insert.
    let read = tab.run(&format!("db.{name}.find()"));
    assert_eq!(rows_of(&read).len(), 1);
    assert!(!read
        .iter()
        .any(|e| matches!(e, SessionEvent::TxState { .. })));
    let write = |id: i32| {
        format!(
            "db.{name}.insertOne({{_id: {id}}}); db.{name}.updateMany({{}}, {{$set: {{by: {id}}}}})"
        )
    };
    tab.run(&write(2));
    tab.is_now(TxState::Open);
    assert_eq!(docs(&t, name).await, [doc! {"_id": 1}]);
    let seen = tab.run(&format!("db.{name}.find({{by: 2}})"));
    assert_eq!(rows_of(&seen).len(), 2, "it sees what it wrote");
    assert_eq!(tab.end(SessionCommand::Commit), Ok(()));
    tab.is_now(TxState::Idle);
    let committed = [doc! {"_id": 1, "by": 2}, doc! {"_id": 2, "by": 2}];
    assert_eq!(docs(&t, name).await, committed);

    tab.run(&write(3));
    tab.is_now(TxState::Open);
    assert_eq!(tab.end(SessionCommand::Rollback), Ok(()));
    tab.is_now(TxState::Idle);
    assert_eq!(docs(&t, name).await, committed);
    // There is nothing to commit.
    assert_eq!(tab.end(SessionCommand::Commit), Ok(()));
    assert_eq!(docs(&t, name).await, committed);
    assert_no_transaction_left(&t, name).await;
}

/// F7 with half of a result read: the rest is not read, nothing is cancelled, and it commits.
#[tokio::test(flavor = "multi_thread")]
async fn a_commit_with_a_page_pending() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "tui_page");
    let name = scratch.name();
    seed(&t, DB, name, (0..3000).map(|i| doc! {"_id": i}).collect()).await;
    let mut tab = Tab::open(&t);
    tab.connected();
    tab.run(&format!("db.{name}.insertOne({{_id: -1}})"));
    tab.is_now(TxState::Open);
    tab.send(&format!("db.{name}.find().batchSize(10)"));
    collect_rows(&tab.events, PAGE_SIZE);
    tab.worker.send(SessionCommand::Commit);
    let events = tab.until(|e| matches!(e, SessionEvent::TxDone { .. }));
    let ended: Vec<_> = events.iter().filter(|e| ends(e)).collect();
    assert!(
        matches!(ended[..], [SessionEvent::Done { rows_fetched, .. }]
            if *rows_fetched == PAGE_SIZE as u64),
        "{events:?}"
    );
    assert_eq!(answer(&events), Ok(()));
    tab.is_now(TxState::Idle);
    assert_eq!(ids(&t, name).await.len(), 3001);
    assert_no_transaction_left(&t, name).await;
}

/// The server ends a transaction nobody touches: the tab hears of it by itself, and a commit
/// after that does not say that it saved.
#[tokio::test(flavor = "multi_thread")]
async fn an_expired_transaction_is_noticed() {
    let Some(t) = replica_set() else { return };
    let scratch = Scratch::new(&t, "tui_expired");
    let name = scratch.name();
    let short = ShortLife::on(&t).await;
    let mut tab = Tab::open(&t);
    let connected = tab.connected();
    assert!(
        matches!(connected[0], SessionEvent::Connected { tx_limit: Some(limit), .. }
            if limit == ShortLife::LIMIT),
        "{connected:?}"
    );
    let insert = format!("db.{name}.insertOne({{_id: 1}})");
    tab.run(&insert);
    tab.is_now(TxState::Open);
    let noticed = tab.connected();
    assert!(
        matches!(
            noticed[..],
            [
                SessionEvent::TxNotice(Msg::MongoTxExpired),
                SessionEvent::TxState {
                    state: TxState::Idle,
                    mode: TxMode::Manual
                }
            ]
        ),
        "{noticed:?}"
    );
    let commit = tab.end(SessionCommand::Commit);
    assert_eq!(commit, Err(says(Msg::MongoTxExpired)));
    assert!(ids(&t, name).await.is_empty());
    // The tab goes on, and nothing of the old one comes back.
    drop(short);
    tab.run(&insert);
    tab.is_now(TxState::Open);
    assert_eq!(tab.end(SessionCommand::Commit), Ok(()));
    assert_eq!(ids(&t, name).await, [1.into()]);
    assert_no_transaction_left(&t, name).await;
}

/// A session of a tab in manual mode, with an insert in its transaction and a check of it that
/// got no answer in time: the network holds it.
async fn unanswered_check(t: &Target, name: &str) -> (LostAnswer, Box<dyn Session>) {
    let network = LostAnswer::late_before(t, "a word that nobody sends", ":check");
    let cfg = with(with_options(t, "directConnection=true"), |_, port, _, _| {
        *port = network.port
    });
    let mut s = open_with(&cfg, None, &attended(), false).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    run(&mut s, &format!("db.{name}.insertOne({{_id: 1}})"))
        .await
        .unwrap();
    let asked = Instant::now();
    assert_eq!(s.check_tx().await, Ok(()));
    let took = asked.elapsed();
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(network.has_seen_other());
    assert_eq!(s.tx_state(), TxState::Open);
    (network, s)
}

/// A check that gets no answer costs nothing: what was written is still there to commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_without_an_answer_loses_nothing() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "check_unanswered");
    let name = scratch.name();
    // A commit waits for the check, but not for ever: it can be asked for again.
    let (network, mut s) = unanswered_check(&t, name).await;
    assert_eq!(s.commit().await, Err(says(Msg::MongoTxCommitNotSent)));
    assert_eq!(s.tx_state(), TxState::Open);
    assert!(ids(&t, name).await.is_empty());
    let answered = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        network.let_other_go();
        Instant::now()
    };
    let commit = async { (s.commit().await, Instant::now()) };
    let ((committed, at), answered) = tokio::join!(commit, answered);
    assert_eq!(committed, Ok(()));
    assert!(at >= answered, "it did not wait for the check");
    assert_eq!(ids(&t, name).await, [1.into()]);
    // And another transaction after it.
    let insert = format!("db.{name}.insertOne({{_id: 2}})");
    run(&mut s, &insert).await.unwrap();
    assert_eq!(s.commit().await, Ok(()));
    assert_eq!(ids(&t, name).await, [1.into(), 2.into()]);
    assert_no_transaction_left(&t, name).await;
}

/// More checks while the first one has no answer say nothing, and do not wait.
#[tokio::test(flavor = "multi_thread")]
async fn checks_behind_an_unanswered_one_do_not_wait() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "check_again");
    let name = scratch.name();
    let (network, mut s) = unanswered_check(&t, name).await;
    for _ in 0..2 {
        let asked = Instant::now();
        assert_eq!(s.check_tx().await, Ok(()));
        let took = asked.elapsed();
        assert!(took < Duration::from_secs(1), "{took:?}");
        assert_eq!(s.tx_state(), TxState::Open);
    }
    network.let_other_go();
    assert_eq!(s.commit().await, Ok(()));
    assert_eq!(ids(&t, name).await, [1.into()]);
    assert_no_transaction_left(&t, name).await;
}

/// Cancelling the statement that comes after it leaves the check, and the transaction, alone.
/// This does not show that a cancel leaves alone a check that the server is running: here the
/// server never got it, and a cancel would find nothing with its comment either way.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_after_an_unanswered_check_loses_nothing() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "check_cancel");
    let name = scratch.name();
    let (network, mut s) = unanswered_check(&t, name).await;
    let running = tokio::time::sleep(Duration::from_millis(500));
    let cancelled = cancel_when(&mut s, "while (true) {}", running).await;
    assert_eq!(cancelled, DbError::Cancelled);
    assert_eq!(s.tx_state(), TxState::Open);
    network.let_other_go();
    assert_eq!(s.commit().await, Ok(()));
    assert_eq!(ids(&t, name).await, [1.into()]);
    assert_no_transaction_left(&t, name).await;
}

/// A write that waits behind the check can be cancelled: it never runs, not even once the check
/// is answered. It was in the transaction, which ends with it, and the commit says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_behind_an_unanswered_check_can_be_cancelled() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "check_write");
    let name = scratch.name();
    let (network, mut s) = unanswered_check(&t, name).await;
    let running = tokio::time::sleep(Duration::from_millis(500));
    let insert = format!("db.{name}.insertOne({{_id: 2}})");
    let cancelled = cancel_when(&mut s, &insert, running).await;
    assert_eq!(cancelled, DbError::Cancelled);
    assert_eq!(s.tx_state(), TxState::Failed);
    network.let_other_go();
    let undone = trf(
        Msg::MongoTxUndone,
        &[("error", &tr(Msg::MongoTxInterrupted))],
    );
    assert_eq!(message(s.commit().await.unwrap_err()), undone);
    assert!(ids(&t, name).await.is_empty());
    run(&mut s, &insert).await.unwrap();
    assert_eq!(s.commit().await, Ok(()));
    assert_eq!(ids(&t, name).await, [2.into()]);
    assert_no_transaction_left(&t, name).await;
}

/// On a single server there is no manual mode: a tab opens in autocommit and says so, and the
/// AI agent's session, which promises that a person commits, does not open at all.
#[tokio::test(flavor = "multi_thread")]
async fn a_standalone_has_no_manual_mode() {
    for t in targets().into_iter().filter(|t| t.name != MONGO_RS) {
        let scratch = Scratch::new(&t, "standalone");
        let name = scratch.name();
        let mut tab = Tab::open(&t);
        let connected = tab.connected();
        assert!(
            matches!(
                connected[..],
                [
                    SessionEvent::Connected {
                        manual_tx: Some(false),
                        ..
                    },
                    SessionEvent::TxState {
                        state: TxState::Idle,
                        mode: TxMode::Auto
                    }
                ]
            ),
            "{}: {connected:?}",
            t.name
        );
        let refused = tab.end(SessionCommand::SetTxMode(TxMode::Manual));
        assert!(
            matches!(refused, Err(DbError::Unsupported(_))),
            "{}: {refused:?}",
            t.name
        );
        tab.run(&format!("db.{name}.insertOne({{_id: 1}})"));
        assert_eq!(ids(&t, name).await, [1.into()], "{}", t.name);

        let spec = SessionSpec::agent(config(&t), None, false, ctx(), CONNECT);
        let agent = Tab::with(spec).until(|_| true);
        assert!(
            matches!(
                agent[..],
                [SessionEvent::ConnectFailed(DbError::Unsupported(_))]
            ),
            "{}: {agent:?}",
            t.name
        );
    }
}

/// The session of the AI agent in its Free mode, as the app uses it.
struct Agent {
    s: Box<dyn Session>,
    /// What waits for the user.
    waiting: Waiting,
}

/// A question about an operation: which one, whether it runs outside the transaction, whether
/// it commits what is there first, and whether its collection is capped.
type Asked = (String, bool, bool, bool);

/// What came of a statement of the agent.
#[derive(Debug)]
struct Ran {
    questions: Vec<Asked>,
    ended: Result<ExecSummary, DbError>,
    /// What the model is told of its writes.
    told: String,
}

impl Agent {
    async fn open(t: &Target, production: bool) -> Agent {
        let mut cfg = config(t);
        cfg.production = production;
        let s = open_agent_session(&cfg, None, &ctx(), CONNECT, false).await;
        let mut s = s.unwrap_or_else(|e| panic!("{}: {e}", t.name));
        s.set_tx_mode(TxMode::Manual).await.unwrap();
        Agent {
            s,
            waiting: Waiting::default(),
        }
    }

    /// Runs `js`, and answers its questions with what `decide` says.
    async fn run(&mut self, js: &str, mut decide: impl AsyncFnMut() -> bool) -> Ran {
        let journal = self.s.write_journal().expect("the agent's has one");
        let mut questions = Vec::new();
        let decide = async |q: &OpQuestion| {
            let op = q.op.rsplit('.').next().unwrap_or_default().to_owned();
            questions.push((op, q.leaves_tx, q.saves_earlier, q.capped));
            decide().await
        };
        let (_, ended) = run_deciding(&mut self.s, js, decide).await;
        let log = journal.read();
        let told = fates(&log, &self.waiting, End::Open, None).for_model();
        self.waiting = std::mem::take(&mut self.waiting).after(&log);
        Ran {
            questions,
            ended,
            told,
        }
    }

    /// The user commits what waits, and it works: what the model is told.
    async fn commit(&mut self) -> String {
        self.s.commit().await.unwrap();
        let open = StatementWrites::begin(Some(TxFate::Open));
        let waiting = std::mem::take(&mut self.waiting);
        fates(&open, &waiting, End::Confirmed, Some(Cause::UserCommitted)).for_model()
    }

    /// Runs `js`, which asks nothing and works.
    async fn works(&mut self, js: &str) -> String {
        let ran = self.run(js, async || panic!("{js}: a question")).await;
        ran.ended.unwrap_or_else(|e| panic!("{js}: {e}"));
        ran.told
    }
}

/// Whether collection `name` of `t` has an index named `index`.
async fn has_index(t: &Target, name: &str, index: &str) -> bool {
    let coll = client(t).database(DB).collection::<Document>(name);
    let names = coll.list_index_names().await.unwrap();
    names.iter().any(|n| n == index)
}

/// Creates collection `name` on `t` again, with these options of the command `create`.
async fn create(t: &Target, name: &str, options: Document) {
    let db = client(t).database(DB);
    db.collection::<Document>(name).drop().await.unwrap();
    let mut cmd = doc! {"create": name};
    cmd.extend(options);
    db.run_command(cmd).await.unwrap();
}

/// What the transaction does not take is asked about first. A no runs nothing and keeps the
/// transaction; a yes commits what came before, as the question says, and no rollback undoes it.
#[tokio::test(flavor = "multi_thread")]
async fn the_agents_session_leaves_the_transaction_only_with_a_yes() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let mut scratch = Scratch::new(&t, "agent_leaves");
    let name = scratch.name().to_owned();
    let log = scratch.also(format!("{name}_log")).to_owned();
    let copy = scratch.also(format!("{name}_copy")).to_owned();
    let of = |op: &str, capped| (op.to_owned(), true, true, capped);
    for (js, asked) in [
        (
            format!("db.{name}.createIndex({{a: 1}})"),
            of("createIndex", false),
        ),
        (
            format!("db.{name}.aggregate([{{$out: '{copy}'}}])"),
            of("aggregate", false),
        ),
        (
            format!("db.{log}.insertOne({{_id: 1}})"),
            of("insertOne", true),
        ),
    ] {
        create(&t, &log, doc! {"capped": true, "size": 4096}).await;
        create(&t, &name, doc! {}).await;
        client(&t)
            .database(DB)
            .collection::<Document>(&copy)
            .drop()
            .await
            .unwrap();
        let ran = || async {
            has_index(&t, &name, "a_1").await
                || !ids(&t, &log).await.is_empty()
                || !ids(&t, &copy).await.is_empty()
        };
        let mut agent = Agent::open(&t, false).await;
        agent
            .works(&format!("db.{name}.insertOne({{_id: 1}})"))
            .await;
        // Whatever the script catches, it ends there.
        let caught = format!("try {{ {js} }} catch (e) {{}} db.{name}.insertOne({{_id: 9}})");
        let no = agent.run(&caught, async || false).await;
        assert_eq!(no.questions, std::slice::from_ref(&asked), "{js}");
        assert!(
            matches!(no.ended, Err(DbError::OpDeclined { .. })),
            "{js}: {:?}",
            no.ended
        );
        assert_eq!(agent.s.tx_state(), TxState::Open, "{js}");
        assert!(ids(&t, &name).await.is_empty(), "{js}");
        assert!(!ran().await, "{js}");

        let yes = agent.run(&js, async || true).await;
        assert_eq!(yes.questions, [asked], "{js}");
        yes.ended.unwrap_or_else(|e| panic!("{js}: {e}"));
        assert_eq!(agent.s.tx_state(), TxState::Idle, "{js}");
        assert_eq!(ids(&t, &name).await, [1.into()], "{js}");
        assert!(ran().await, "{js}");
        // Its user knew: nobody has to say it again.
        assert_eq!(agent.s.saved_by().take(), None, "{js}");
        let saved = "Saved, do not write again: what earlier statements wrote, 1. ";
        assert!(yes.told.starts_with(saved), "{js}: {}", yes.told);
        assert_eq!(yes.told.lines().count(), 1, "{js}: {}", yes.told);

        // What comes after is in another transaction.
        agent
            .works(&format!("db.{name}.insertOne({{_id: 2}})"))
            .await;
        agent.s.rollback().await.unwrap();
        assert_eq!(ids(&t, &name).await, [1.into()], "{js}");
        assert!(ran().await, "{js}");
    }
    assert_no_transaction_left(&t, &name).await;
}

/// While the user thinks, somebody else turns the collection into one that no transaction
/// takes writes to. The yes was for a write that waits for F7: it does not run outside, and
/// nothing is saved. The next write to it is asked about, as one outside.
#[tokio::test(flavor = "multi_thread")]
async fn a_collection_that_changed_during_the_question_is_not_written_outside() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let mut scratch = Scratch::new(&t, "agent_type");
    let name = scratch.name().to_owned();
    let other = scratch.also(format!("{name}_other")).to_owned();
    for (options, capped) in [
        (doc! {"capped": true, "size": 4096}, true),
        (doc! {"timeseries": {"timeField": "at"}}, false),
    ] {
        create(&t, &name, doc! {}).await;
        create(&t, &other, doc! {}).await;
        seed(&t, DB, &name, vec![doc! {"_id": 1}]).await;
        // Of its transaction, `other` is what it has written before.
        let mut agent = Agent::open(&t, true).await;
        agent
            .works(&format!("db.{other}.insertOne({{_id: 1}})"))
            .await;
        let js = format!("db.{name}.deleteMany({{}})");
        let ran = agent
            .run(&js, async || {
                create(&t, &name, options.clone()).await;
                let theirs = doc! {"_id": 5, "at": DateTime::now()};
                seed(&t, DB, &name, vec![theirs]).await;
                true
            })
            .await;
        let inside = ("deleteMany".to_owned(), false, false, false);
        assert_eq!(ran.questions, [inside], "{options}");
        assert!(ran.ended.is_err(), "{options}");
        assert_eq!(ran.told, TX_ROLLED_BACK, "{options}");
        assert_eq!(agent.s.tx_state(), TxState::Failed, "{options}");
        let undone = message(agent.s.commit().await.unwrap_err());
        assert!(
            undone.starts_with(start_of(Msg::MongoTxUndone)),
            "{options}: {undone}"
        );
        assert!(ids(&t, &other).await.is_empty(), "{options}");
        assert_eq!(ids(&t, &name).await, [5.into()], "{options}");

        // The collection was asked about before, as it was then.
        agent
            .works(&format!("db.{other}.insertOne({{_id: 2}})"))
            .await;
        let js = format!("db.{name}.insertOne({{_id: 6, at: new Date()}})");
        let ran = agent.run(&js, async || true).await;
        let outside = ("insertOne".to_owned(), true, true, capped);
        assert_eq!(ran.questions, [outside], "{options}");
        ran.ended.unwrap_or_else(|e| panic!("{options}: {e}"));
        assert_eq!(ids(&t, &other).await, [2.into()], "{options}");
        assert_eq!(ids(&t, &name).await.len(), 2, "{options}");
    }
    assert_no_transaction_left(&t, &other).await;
}

/// The same between two statements: a transaction that wrote to the collection when it could
/// says nothing of now.
#[tokio::test(flavor = "multi_thread")]
async fn a_collection_that_changed_since_the_last_statement_loses_one_statement() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "agent_type_later");
    let name = scratch.name();
    let mut agent = Agent::open(&t, false).await;
    let insert = |id: i32| format!("db.{name}.insertOne({{_id: {id}}})");
    agent.works(&insert(1)).await;
    agent.s.commit().await.unwrap();
    create(&t, name, doc! {"capped": true, "size": 4096}).await;
    let ran = agent.run(&insert(2), async || true).await;
    assert_eq!(ran.questions, []);
    assert!(ran.ended.is_err());
    assert_eq!(ran.told, TX_ROLLED_BACK);
    assert!(ids(&t, name).await.is_empty());
    let ran = agent.run(&insert(3), async || true).await;
    let outside = ("insertOne".to_owned(), true, false, true);
    assert_eq!(ran.questions, [outside]);
    ran.ended.unwrap();
    assert_eq!(
        ran.told,
        format!("Saved, do not write again: 1. insertOne on {DB}.{name}")
    );
    assert_eq!(ids(&t, name).await, [3.into()]);
}

/// A tab that wrote to a capped collection which somebody else then made a common one: `F8`
/// undoes what the tab writes to it, and what it wrote before that.
#[tokio::test(flavor = "multi_thread")]
async fn a_collection_no_longer_capped_is_undone_by_a_rollback() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let mut scratch = Scratch::new(&t, "tui_uncapped");
    let name = scratch.name().to_owned();
    let other = scratch.also(format!("{name}_other")).to_owned();
    for options in [
        doc! {"capped": true, "size": 4096},
        doc! {"timeseries": {"timeField": "at"}},
    ] {
        create(&t, &name, options.clone()).await;
        create(&t, &other, doc! {}).await;
        let mut tab = Tab::open(&t);
        tab.connected();
        tab.run(&format!("db.{name}.insertOne({{at: new Date()}})"));
        assert_eq!(ids(&t, &name).await.len(), 1, "{options}");
        create(&t, &name, doc! {}).await;

        tab.run(&format!("db.{other}.insertOne({{_id: 1}})"));
        tab.is_now(TxState::Open);
        // The state does not change again until the rollback.
        tab.run(&format!("db.{name}.insertOne({{_id: 2}})"));
        assert!(ids(&t, &other).await.is_empty(), "{options}");
        assert!(ids(&t, &name).await.is_empty(), "{options}");
        assert_eq!(tab.end(SessionCommand::Rollback), Ok(()), "{options}");
        tab.is_now(TxState::Idle);
        assert!(ids(&t, &other).await.is_empty(), "{options}");
        assert!(ids(&t, &name).await.is_empty(), "{options}");
    }
    assert_no_transaction_left(&t, &name).await;
}

/// A tab is told when an operation commits what it wrote before, and which one it was: a
/// rollback after it answers that it worked, and undoes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_tab_is_told_which_operation_saved_its_work() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let mut scratch = Scratch::new(&t, "tui_saved");
    let name = scratch.name().to_owned();
    let log = scratch.also(format!("{name}_log")).to_owned();
    create(&t, &log, doc! {"capped": true, "size": 4096}).await;
    create(&t, &name, doc! {}).await;
    let mut tab = Tab::open(&t);
    tab.connected();
    let told = |events: &[SessionEvent]| -> Vec<String> {
        let op = |e: &SessionEvent| match e {
            SessionEvent::TxSavedBy { op, .. } => Some(op.clone()),
            _ => None,
        };
        events.iter().filter_map(op).collect()
    };
    let ops = [
        (format!("db.{log}.insertOne({{_id: 1}})"), "insertOne", &log),
        (
            format!("db.{name}.createIndex({{a: 1}})"),
            "createIndex",
            &name,
        ),
        (format!("db.{log}.drop()"), "drop", &log),
    ];
    for (i, (js, method, coll)) in ops.iter().enumerate() {
        let insert = tab.run(&format!("db.{name}.insertOne({{_id: {i}}})"));
        assert_eq!(told(&insert), [""; 0], "{js}");
        tab.is_now(TxState::Open);
        assert_eq!(ids(&t, &name).await.len(), i, "{js}");
        // Told as soon as there is a result to show, or once the statement is over.
        tab.send(js);
        let (mut done, mut idle) = (false, false);
        let events = tab.until(|e| {
            done |= matches!(e, SessionEvent::Done { .. });
            idle |= matches!(
                e,
                SessionEvent::TxState {
                    state: TxState::Idle,
                    ..
                }
            );
            done && idle
        });
        assert_eq!(told(&events), [format!("db.{coll}.{method}")], "{js}");
        assert_eq!(ids(&t, &name).await.len(), i + 1, "{js}");
        assert_eq!(tab.end(SessionCommand::Rollback), Ok(()), "{js}");
        assert_eq!(ids(&t, &name).await.len(), i + 1, "{js}");
    }
    // With nothing open there is nothing to tell.
    let events = tab.run(&format!("db.{name}.createIndex({{b: 1}})"));
    assert_eq!(told(&events), [""; 0]);
    assert_no_transaction_left(&t, &name).await;
}

/// On a production connection a tab is asked before an operation that saves what it wrote, and
/// told where a destructive one goes. A no leaves the transaction open; the same operation asks
/// nothing when there is nothing to save.
#[tokio::test(flavor = "multi_thread")]
async fn a_production_tab_saves_its_work_only_with_a_yes() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let mut scratch = Scratch::new(&t, "tui_asks");
    let name = scratch.name().to_owned();
    let log = scratch.also(format!("{name}_log")).to_owned();
    create(&t, &log, doc! {"capped": true, "size": 4096}).await;
    create(&t, &name, doc! {}).await;
    let mut cfg = config(&t);
    cfg.production = true;
    let mut s = open_with(&cfg, None, &attended(), false).await;
    s.set_tx_mode(TxMode::Manual).await.unwrap();
    let mut asked = async |js: &str, allow: bool| {
        let mut questions = Vec::new();
        let decide = async |q: &OpQuestion| {
            questions.push((q.leaves_tx, q.saves_earlier, q.capped));
            allow
        };
        let (_, ended) = run_deciding(&mut s, js, decide).await;
        (questions, ended, s.tx_state())
    };
    let index = format!("db.{name}.createIndex({{a: 1}})");
    let to_log = format!("db.{log}.insertOne({{_id: 1}})");
    let empty_log = format!("db.{log}.deleteMany({{}})");
    let drop_log = format!("db.{log}.drop()");

    // With nothing to save, only what is destructive asks.
    for (js, want) in [
        (&index, vec![]),
        (&to_log, vec![]),
        (&empty_log, vec![(true, false, true)]),
    ] {
        let (questions, ended, state) = asked(js, true).await;
        assert_eq!((questions, state), (want, TxState::Idle), "{js}");
        ended.unwrap_or_else(|e| panic!("{js}: {e}"));
    }
    assert!(has_index(&t, &name, "a_1").await);
    assert!(ids(&t, &log).await.is_empty());

    for (i, (js, capped)) in [
        (&index, false),
        (&to_log, true),
        (&empty_log, true),
        (&drop_log, false),
    ]
    .into_iter()
    .enumerate()
    {
        let insert = format!("db.{name}.insertOne({{_id: {i}}})");
        let (questions, ended, state) = asked(&insert, false).await;
        assert_eq!((questions, state), (vec![], TxState::Open), "{js}");
        ended.unwrap();
        // One in the transaction has nothing to add.
        let inside = format!("db.{name}.deleteMany({{}})");
        let (questions, ..) = asked(&inside, false).await;
        assert_eq!(questions, [(false, false, false)], "{js}");

        let (questions, ended, state) = asked(js, false).await;
        assert_eq!(questions, [(true, true, capped)], "{js}");
        assert!(matches!(ended, Err(DbError::OpDeclined { .. })), "{js}");
        assert_eq!(state, TxState::Open, "{js}");
        assert_eq!(ids(&t, &name).await.len(), i, "{js}");

        let (questions, ended, state) = asked(js, true).await;
        assert_eq!(questions, [(true, true, capped)], "{js}");
        ended.unwrap_or_else(|e| panic!("{js}: {e}"));
        assert_eq!(state, TxState::Idle, "{js}");
        assert_eq!(ids(&t, &name).await.len(), i + 1, "{js}");
    }
    assert_no_transaction_left(&t, &name).await;
}

/// No `bulkWrite` is half outside the transaction and half in it: of one that says how many
/// operations it completed, all of them are saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_bulk_is_on_one_side_of_the_transaction() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "tui_bulk");
    let name = scratch.name();
    let bulk = format!(
        "db.{name}.bulkWrite([{{insertOne: {{document: {{_id: 1}}}}}}, \
         {{updateOne: {{filter: {{_id: 1}}, update: {{$inc: {{n: 1}}}}}}}}], {{ordered: false}})"
    );
    let capped = doc! {"capped": true, "size": 4096};
    // Whether it is a common one by the time of the `bulkWrite`.
    for changed in [true, false] {
        create(&t, name, capped.clone()).await;
        let mut tab = Tab::open(&t);
        tab.connected();
        tab.run(&format!("db.{name}.insertOne({{_id: 0, n: 0}})"));
        if changed {
            create(&t, name, doc! {}).await;
        }
        seed(&t, DB, name, vec![doc! {"_id": 1, "n": 0}]).await;
        tab.send(&bulk);
        let events = tab.until(ends);
        let Some(SessionEvent::Failed { error, .. }) = events.last() else {
            panic!("{events:?}");
        };
        let said = message(error.clone());
        let half = trf(
            Msg::MongoBulkFailed,
            &[("error", &""), ("done", &1), ("total", &2)],
        );
        let updated = docs(&t, name).await.contains(&doc! {"_id": 1, "n": 1});
        assert_eq!(said.contains(half.trim()), !changed, "{said}");
        assert_eq!(updated, !changed, "{said}");
        assert_eq!(tab.end(SessionCommand::Rollback), Ok(()));
        let after = docs(&t, name).await.contains(&doc! {"_id": 1, "n": 1});
        assert_eq!(after, updated, "{said}");
    }
    assert_no_transaction_left(&t, name).await;
}

/// Runs `cmd`, which works, on `t` in the session with this `lsid`, which the driver does not let
/// anybody choose: one message of the wire protocol there, and its answer back.
fn send_as(t: &Target, lsid: &Document, cmd: Document) {
    use std::io::{Read, Write};
    const OP_MSG: i32 = 2013;
    let mut cmd = cmd;
    cmd.insert("lsid", doc! {"id": lsid.get("id")});
    let body = cmd.to_vec().unwrap();
    // The header, no flags, and one section: the command.
    let size = i32::try_from(16 + 4 + 1 + body.len()).unwrap();
    let mut message = Vec::new();
    for n in [size, 1, 0, OP_MSG, 0] {
        message.extend(n.to_le_bytes());
    }
    message.push(0);
    message.extend(body);
    let mut server = std::net::TcpStream::connect(("127.0.0.1", t.port)).unwrap();
    server.write_all(&message).unwrap();
    let mut size = [0; 4];
    server.read_exact(&mut size).unwrap();
    let mut answer = vec![0; usize::try_from(i32::from_le_bytes(size)).unwrap() - 4];
    server.read_exact(&mut answer).unwrap();
    let answer = Document::from_reader(&answer[12 + 4 + 1..]).unwrap();
    assert_eq!(answer.get_f64("ok").ok(), Some(1.0), "{answer}");
}

/// The transaction ends, one way or the other, while a question about an operation outside is
/// open. The yes was for committing what is there and then running it: the server does not take
/// the commit, so nothing runs, and nobody says that something was saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_runs_nothing_outside_a_transaction_that_ended() {
    let Some(t) = replica_set() else { return };
    let mut scratch = Scratch::new(&t, "agent_ended");
    let name = scratch.name().to_owned();
    let log = scratch.also(format!("{name}_log")).to_owned();
    create(&t, &log, doc! {"capped": true, "size": 4096}).await;
    create(&t, &name, doc! {}).await;
    let watcher = client(&t);
    let _short = ShortLife::on(&t).await;
    // The server ends it by itself.
    let expires = async || {
        let gone = || async { open_transactions(&watcher).await.is_empty() };
        wait_for("the end of the transaction", gone).await;
        true
    };
    // Another one begins in the same session: the server refuses the commit of an old one.
    let replaced = async || {
        let open = open_transactions(&watcher).await;
        let [ours] = &open[..] else {
            panic!("{open:?}")
        };
        let lsid = doc! {"id": ours.get("session")};
        let newer = ours.get_i64("number").unwrap() + 1;
        let begin = doc! {
            "find": &name, "$db": DB,
            "txnNumber": newer, "startTransaction": true, "autocommit": false,
        };
        send_as(&t, &lsid, begin);
        let abort = doc! {
            "abortTransaction": 1, "$db": "admin", "txnNumber": newer, "autocommit": false,
        };
        send_as(&t, &lsid, abort);
        true
    };
    let ops = [
        format!("db.{name}.createIndex({{a: 1}})"),
        format!("db.{log}.insertOne({{_id: 1}})"),
    ];
    for op in &ops {
        for by_itself in [true, false] {
            let what = format!("{op} by_itself={by_itself}");
            let mut agent = Agent::open(&t, false).await;
            agent
                .works(&format!("db.{name}.insertOne({{_id: 1}})"))
                .await;
            // Nor does a script that goes on whatever happens.
            let js = format!("try {{ {op} }} catch (e) {{}} {op}");
            let ran = if by_itself {
                agent.run(&js, expires).await
            } else {
                agent.run(&js, replaced).await
            };
            assert_eq!(ran.questions.len(), 1, "{what}");
            assert!(ran.questions[0].1 && ran.questions[0].2, "{what}");
            let why = message(ran.ended.unwrap_err());
            if by_itself {
                assert_eq!(why, tr(Msg::MongoTxExpired), "{what}");
            } else {
                assert!(
                    why.starts_with(start_of(Msg::MongoTxFailed)),
                    "{what}: {why}"
                );
            }
            assert_eq!(ran.told, TX_ROLLED_BACK, "{what}");
            assert!(ids(&t, &name).await.is_empty(), "{what}");
            assert!(ids(&t, &log).await.is_empty(), "{what}");
            assert!(!has_index(&t, &name, "a_1").await, "{what}");
            // The user's commit saves nothing either.
            assert!(agent.s.commit().await.is_err(), "{what}");
            assert_eq!(agent.s.tx_state(), TxState::Idle, "{what}");
            assert!(ids(&t, &name).await.is_empty(), "{what}");
        }
    }
    assert_no_transaction_left(&t, &name).await;
}

/// The model gets the rows it may have, and the reading stops with a transaction open: also in
/// the middle of a batch that takes long, which is waited for. What was written is still there
/// to commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_that_is_enough_keeps_the_transaction() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "agent_enough");
    let name = scratch.name();
    // The second batch takes two seconds.
    let slow = 150;
    let all = (0..1000).map(|i| doc! {"_id": i, "slow": i == slow});
    seed(&t, DB, name, all.collect()).await;
    let watcher = client(&t);
    let spec = SessionSpec::agent(config(&t), None, false, ctx(), CONNECT);
    let mut tab = Tab::with(spec);
    tab.connected();
    let filter = "{$where: 'function() { const t = Date.now(); \
                  while (this.slow && Date.now() - t < 2000) {} return true }'}";
    for (id, find) in [(-1, "find()".to_owned()), (-2, format!("find({filter})"))] {
        tab.run(&format!("db.{name}.insertOne({{_id: {id}}})"));
        tab.is_now(TxState::Open);
        let run_id = tab.send(&format!("db.{name}.{find}.batchSize(100)"));
        let rows = rows_of(&collect_rows(&tab.events, 100)).len();
        let is_slow = find != "find()";
        if is_slow {
            let reading = || async { dbtui_ops(&watcher, name).await > 0 };
            wait_for("the second batch", reading).await;
        }
        let stopped = Instant::now();
        tab.worker.send(SessionCommand::StopReading { run_id });
        let events = tab.until(ends);
        if is_slow {
            let took = stopped.elapsed();
            assert!(
                took > Duration::from_millis(500),
                "it did not wait: {took:?}"
            );
        }
        let more = rows_of(&events).len();
        assert!(
            matches!(events.last(), Some(SessionEvent::Done { rows_fetched, .. })
                if *rows_fetched == (rows + more) as u64),
            "{find}: {events:?}"
        );
        assert!(rows + more < 1000, "{find}: {rows} and {more}");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SessionEvent::TxState { .. })),
            "{find}: {events:?}"
        );
        assert_eq!(tab.end(SessionCommand::Commit), Ok(()), "{find}");
        tab.is_now(TxState::Idle);
        assert!(ids(&t, name).await.contains(&id.into()), "{find}");
    }
    assert_no_transaction_left(&t, name).await;
}

/// The documents that [`fill`] makes: more than the server deletes at a time.
const COUNT: i32 = 30;

/// Collection `name` on `t`, new, `capped` or not: [`COUNT`] documents, whose `u` is unique,
/// and a validator that wants an `n` in each.
async fn fill(t: &Target, name: &str, capped: bool) {
    let mut options = doc! {"validator": {"n": {"$exists": true}}};
    if capped {
        options.extend(doc! {"capped": true, "size": 1 << 20});
    }
    create(t, name, options).await;
    let coll = client(t).database(DB).collection::<Document>(name);
    let unique = IndexOptions::builder().unique(true).build();
    let index = IndexModel::builder().keys(doc! {"u": 1}).options(unique);
    coll.create_index(index.build()).await.unwrap();
    let all = (1..=COUNT).map(|i| doc! {"_id": i, "n": i, "u": i});
    seed(t, DB, name, all.collect()).await;
}

/// How many documents were added, removed or changed between `before` and `after`.
fn changed(before: &[Document], after: &[Document]) -> usize {
    let new = after.iter().filter(|d| !before.contains(d));
    let ids: Vec<_> = after.iter().map(|d| d.get("_id")).collect();
    let gone = before.iter().filter(|d| !ids.contains(&d.get("_id")));
    new.count() + gone.count()
}

/// What the model is told of each write, next to what is in the collection: of one that is
/// "saved" all is there, and of one that is "not saved" nothing. Each runs on a collection that
/// a transaction takes, and on a capped one, which the user lets it write to outside.
#[tokio::test(flavor = "multi_thread")]
async fn the_model_is_told_the_truth_about_each_write() {
    let Some(t) = replica_set() else { return };
    let _life = long_life().await;
    let scratch = Scratch::new(&t, "agent_fates");
    let name = scratch.name();
    let saved = |what: &str| format!("Saved, do not write again: 1. {what} on {DB}.{name}");
    let not_saved = |what: &str| format!("Not saved: 1. {what} on {DB}.{name}");
    let halfway = |what: &str| {
        format!(
            "Nobody knows whether these were saved, check the data first: 1. {what} on \
             {DB}.{name} (it may have changed only some documents)"
        )
    };
    let all = usize::try_from(COUNT).unwrap();
    // How many documents one that fails halfway may have changed.
    let some = 1..=all - 1;
    // 101, 102 and so on up to 128, and 128 again.
    let update = "[{$set: {u: {$min: [{$add: ['$_id', 100]}, 128]}}}]";
    // It fails at the document 25.
    let stops =
        "{$where: 'function() { if (this._id == 25) throw new Error(\"stop\"); return true }'}";
    let command =
        |cmd: &str| format!("db.runCommand({{{cmd}}})").replace("$c", &format!("'{name}'"));
    // The write, what the model is told of it outside a transaction, and how many documents it
    // really changed there.
    let methods = [
        (
            format!("updateMany({{}}, {update})"),
            halfway("updateMany"),
            some.clone(),
        ),
        (format!("deleteMany({stops})"), halfway("deleteMany"), some.clone()),
        // A duplicate in the middle, and as the first one.
        (
            "insertMany([{_id: 36, n: 36, u: 36}, {_id: 1, n: 1, u: 37}, {_id: 38, n: 38, u: 38}])".into(),
            halfway("insertMany"),
            1..=1,
        ),
        (
            "insertMany([{_id: 36, n: 36, u: 36}, {_id: 1, n: 1, u: 37}, {_id: 38, n: 38, u: 38}], \
             {ordered: false})"
                .into(),
            halfway("insertMany"),
            2..=2,
        ),
        (
            "insertMany([{_id: 1, n: 1, u: 37}, {_id: 38, n: 38, u: 38}])".into(),
            not_saved("insertMany"),
            0..=0,
        ),
        // One document, which the validator refuses.
        (
            "insertOne({_id: 36, u: 36})".into(),
            not_saved("insertOne"),
            0..=0,
        ),
        (
            "updateOne({_id: 1}, {$unset: {n: 1}})".into(),
            not_saved("updateOne"),
            0..=0,
        ),
        (
            "findOneAndUpdate({_id: 1}, {$unset: {n: 1}})".into(),
            not_saved("findOneAndUpdate"),
            0..=0,
        ),
        // Two that work.
        (
            "insertOne({_id: 36, n: 36, u: 36})".into(),
            saved("insertOne"),
            1..=1,
        ),
        (
            "updateMany({}, {$inc: {n: 1}})".into(),
            saved("updateMany"),
            all..=all,
        ),
    ];
    for (method, told, really) in methods {
        let js = format!("db.{name}.{method}");
        for capped in [false, true] {
            let what = format!("{js} capped={capped}");
            fill(&t, name, capped).await;
            let before = docs(&t, name).await;
            let mut agent = Agent::open(&t, false).await;
            let ran = agent.run(&js, async || true).await;
            assert_eq!(ran.questions.len(), usize::from(capped), "{what}");
            if capped {
                assert_eq!(ran.told, told, "{what}");
                assert_eq!(ran.ended.is_ok(), told.starts_with("Saved"), "{what}");
                let n = changed(&before, &docs(&t, name).await);
                assert!(really.contains(&n), "{what}: {n}");
                continue;
            }
            assert_eq!(docs(&t, name).await, before, "{what}");
            if ran.ended.is_ok() {
                // It waits for the user, and is saved once they say so.
                assert!(
                    ran.told.starts_with("Waiting for the user"),
                    "{what}: {}",
                    ran.told
                );
                assert_eq!(
                    agent.commit().await,
                    format!("The user committed the open transaction.\n{told}")
                );
                let n = changed(&before, &docs(&t, name).await);
                assert!(really.contains(&n), "{what}: {n}");
            } else {
                assert_eq!(ran.told, TX_ROLLED_BACK, "{what}");
                assert!(agent.s.commit().await.is_err(), "{what}");
                assert_eq!(docs(&t, name).await, before, "{what}");
            }
        }
    }

    // A command always runs outside. Its error may be inside an answer that says `ok: 1`.
    for (cmd, told, really) in [
        (
            "insert: $c, documents: [{_id: 1, n: 1, u: 37}]".to_owned(),
            not_saved("runCommand insert"),
            0..=0,
        ),
        (
            "insert: $c, documents: [{_id: 36, u: 36}]".into(),
            not_saved("runCommand insert"),
            0..=0,
        ),
        (
            "insert: $c, documents: [{_id: 36, n: 36, u: 36}, {_id: 1, n: 1, u: 37}]".into(),
            halfway("runCommand insert"),
            1..=1,
        ),
        (
            format!("update: $c, updates: [{{q: {{}}, u: {update}, multi: true}}]"),
            halfway("runCommand update"),
            some.clone(),
        ),
        (
            format!("delete: $c, deletes: [{{q: {stops}, limit: 0}}]"),
            halfway("runCommand delete"),
            some.clone(),
        ),
        (
            "findAndModify: $c, query: {_id: 1}, update: {$unset: {n: 1}}".into(),
            not_saved("runCommand findAndModify"),
            0..=0,
        ),
        (
            "insert: $c, documents: [{_id: 36, n: 36, u: 36}]".into(),
            saved("runCommand insert"),
            1..=1,
        ),
    ] {
        fill(&t, name, false).await;
        let before = docs(&t, name).await;
        let mut agent = Agent::open(&t, false).await;
        let ran = agent.run(&command(&cmd), async || true).await;
        assert_eq!(ran.questions.len(), 1, "{cmd}");
        assert_eq!(ran.told, told, "{cmd}");
        let n = changed(&before, &docs(&t, name).await);
        assert!(really.contains(&n), "{cmd}: {n}");
    }

    // One of each in a script: what was in the transaction is saved by the command after it.
    fill(&t, name, false).await;
    let before = docs(&t, name).await;
    let mut agent = Agent::open(&t, false).await;
    let js = format!(
        "db.{name}.insertOne({{_id: 36, n: 36, u: 36}}); {}; \
         db.{name}.insertOne({{_id: 37, n: 37, u: 37}}); db.{name}.insertOne({{_id: 38}})",
        command("insert: $c, documents: [{_id: 1, n: 1, u: 39}]"),
    );
    let ran = agent.run(&js, async || true).await;
    assert!(ran.ended.is_err());
    let on = format!("on {DB}.{name}");
    assert_eq!(
        ran.told,
        format!(
            "Saved, do not write again: 1. insertOne {on}\n\
             Not saved: 2. runCommand insert {on}, 3. insertOne {on}, 4. insertOne {on}"
        )
    );
    let after = docs(&t, name).await;
    assert_eq!(changed(&before, &after), 1);
    assert_eq!(after[all], doc! {"_id": 36, "n": 36, "u": 36});
    assert_no_transaction_left(&t, name).await;
}
