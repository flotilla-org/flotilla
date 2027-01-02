//! Joining a fleet and approving a reply, as two people's hosts drive them,
//! through two real Tenders: this test binary runs again as each. A local
//! route stands in for the SSH one, which Tender's own tests cover.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use rigging_alloc::allocations;
use tempfile::TempDir;
use tender::daemon::{serve, Paths};
use tender_client::TenderControl;
use tender_types::api::{Invite, MakeInvite, Parts, PeerRoute, PublishEndpoint, TrustedInstance, INVITES, TRUSTED};
use tender_types::{Label, PublicationId, Scope};
use wheelhouse_tables_http::joining::{inviter, person, Joining, Opened, Said, Stage};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const WAIT: Duration = Duration::from_secs(15);
/// Set, to its root, for the copy of this binary that is a Tender.
const SERVES: &str = "WHEELHOUSE_JOINING_TEST_TENDER";

struct Node {
    root: TempDir,
    child: Child,
}

impl Node {
    fn start() -> Node {
        let root = tempfile::Builder::new().prefix("wj-").tempdir_in("/tmp").unwrap();
        fs::create_dir(root.path().join("home")).unwrap();
        let mut command = Command::new(env::current_exe().unwrap());
        command.args(["--exact", "a_copy_of_this_test_is_a_tender", "--nocapture"]).env(SERVES, root.path());
        command.env("HOME", root.path().join("home")).env("USER", "ada");
        let node = Node { child: command.spawn().unwrap(), root };
        node.until("Tender to answer", |tender| async move { tender.identity().await.is_ok() });
        node
    }

    fn paths(&self) -> Paths {
        paths(self.root.path())
    }

    fn ask<T, F: std::future::Future<Output = T>>(&self, ask: impl Fn(TenderControl) -> F) -> T {
        let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        tokio.block_on(ask(TenderControl::open(&self.paths().runtime).unwrap()))
    }

    fn until<F: std::future::Future<Output = bool>>(&self, what: &str, done: impl Fn(TenderControl) -> F) {
        let started = Instant::now();
        while !self.ask(&done) {
            assert!(started.elapsed() < WAIT, "waited too long for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Asks what a client of Tender's has no call for.
    fn post<T: serde::de::DeserializeOwned>(&self, path: &str, body: &impl serde::Serialize) -> T {
        use std::io::{Read, Write};
        let body = serde_json::to_string(body).unwrap();
        let mut stream = std::os::unix::net::UnixStream::connect(self.paths().control_socket()).unwrap();
        let head = format!(
            "POST {path} HTTP/1.1\r\nhost: tender\r\nconnection: close\r\naccept: application/json\r\ncontent-type: application/json"
        );
        write!(stream, "{head}\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{answer}");
        serde_json::from_str(body).unwrap()
    }

    fn invite(&self, parts: &[(&str, &str)]) -> Invite {
        let parts: Parts = parts.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect();
        let host_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGPKSlqcvPKLyqdRa4DTYMO/ETeDc21CKtihzLYwB3EC".to_owned();
        self.post(INVITES, &MakeInvite { address: "ada@127.0.0.1:1".into(), name: "kiwi".into(), host_key: Some(host_key), parts })
    }

    fn trusted(&self) -> Vec<String> {
        self.ask(|tender| async move { tender.trusted().await.unwrap() }).into_iter().map(|member| member.fingerprint.0).collect()
    }

    fn fingerprint(&self) -> String {
        self.ask(|tender| async move { tender.identity().await.unwrap() }).fingerprint.0
    }

    fn publish(&self, name: &str) -> String {
        let endpoint = self.root.path().join("flotillad.sock");
        // Something listens there for as long as the test runs: a door with nothing behind it isn't open.
        if !endpoint.exists() {
            std::mem::forget(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
        }
        let id = PublicationId { scope: Scope(format!("tender/{}", self.fingerprint())), name: name.into() };
        let audience: Option<BTreeSet<_>> = None;
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label("http".into()),
            display: String::new(),
            endpoint,
            audience,
            needs_caller: false,
        };
        self.ask(|tender| {
            let request = request.clone();
            async move { tender.publish(&request).await.unwrap() }
        });
        id.to_string()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn paths(root: &Path) -> Paths {
    Paths { config: root.join("config"), state: root.join("state"), runtime: root.join("run") }
}

#[test]
fn a_copy_of_this_test_is_a_tender() {
    let Some(root) = env::var_os(SERVES) else { return };
    let tokio = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    tokio.block_on(serve(paths(Path::new(&root)))).unwrap();
}

/// One person's Wheelhouse, as its host drives it.
struct Person {
    joining: Joining,
    file: PathBuf,
    runtime: PathBuf,
    woken: Receiver<()>,
}

impl Person {
    fn at(node: &Node) -> Person {
        let (file, runtime) = (node.root.path().join("wheelhouse/joining.json"), node.paths().runtime);
        let (joining, woken) = open(&runtime, &file);
        Person { joining, file, runtime, woken }
    }

    /// Wheelhouse quits, and is opened again.
    fn restart(&mut self) {
        (self.joining, self.woken) = open(&self.runtime, &self.file);
    }

    /// Looks only when woken, as an idle host does.
    fn until(&mut self, what: &str, done: impl Fn(&Joining) -> bool) {
        let started = Instant::now();
        while !done(&self.joining) {
            // Tender's news of other things wakes it too.
            self.woken
                .recv_timeout(WAIT.saturating_sub(started.elapsed()))
                .unwrap_or_else(|_| panic!("waited too long for {what}: {:?}", self.joining.trouble()));
            self.joining.poll();
        }
    }

    fn answered(&mut self) {
        self.until("Tender's answer", |joining| !joining.busy());
    }

    fn opens(&mut self, message: &str) -> Opened {
        self.joining.open(message);
        self.answered();
        assert_eq!(self.joining.trouble(), "");
        self.joining.opened().expect("something open").clone()
    }

    fn stage(&self) -> Stage {
        self.joining.joins()[0].stage
    }

    /// Its reply and the check number it shows.
    fn replies(&mut self, invite: &Invite) -> (String, String) {
        self.opens(&invite.link);
        self.joining.join("grace", "Grace's Studio");
        self.answered();
        assert_eq!((self.joining.trouble(), self.joining.opened()), ("", None));
        let join = self.joining.joins().last().unwrap();
        (join.reply.link.clone(), join.reply.check.clone())
    }
}

fn open(runtime: &Path, file: &Path) -> (Joining, Receiver<()>) {
    let (wake, woken) = channel();
    let wake = std::sync::Mutex::new(wake);
    let wake = Box::new(move || wake.lock().unwrap().send(()).unwrap_or_default());
    (Joining::new(runtime.to_owned(), file.to_owned(), wake), woken)
}

const LAB: [(&str, &str); 4] = [("fleet", "lab"), ("inviter", "ada"), ("person", "grace"), ("invited", "2026-12-31")];

#[test]
fn a_fleet_is_joined_once_both_people_say_the_numbers_match() {
    let (home, studio) = (Node::start(), Node::start());
    let (mut ada, mut grace) = (Person::at(&home), Person::at(&studio));
    let invite = home.invite(&LAB);

    // Looking at it changes nothing, and says who asks and what to be called.
    let Opened::Invite { invite: seen, person: name, computer } = grace.opens(&format!(" {}\n", invite.link)) else {
        panic!("not an invite")
    };
    assert_eq!((seen.fleet(), inviter(&seen), name.as_str()), ("lab", "ada", "grace"));
    assert!(!computer.is_empty());
    assert!(!studio.paths().state.join("ssh_key").exists());

    let (reply, check) = grace.replies(&invite);
    assert_eq!((grace.stage(), studio.trusted().len()), (Stage::Compare, 0));
    let Opened::Reply(read) = ada.opens(&reply) else { panic!("not a reply") };
    assert_eq!((person(&read), read.machine(), read.invite.invited_on()), ("grace", "Grace's Studio", "2026-12-31"));
    assert_eq!(read.check, check, "both show one number");
    assert_eq!(home.trusted().len(), 0);

    // Nothing is lost by closing Wheelhouse, before or after comparing.
    grace.restart();
    assert_eq!((grace.stage(), &grace.joining.joins()[0].reply.check), (Stage::Compare, &check));
    grace.joining.compared(&reply, true);
    grace.answered();
    assert_eq!((grace.stage(), studio.trusted()), (Stage::Waiting, vec![home.fingerprint()]));
    grace.restart();
    ada.joining.answer(true);
    ada.answered();
    assert!(matches!(ada.joining.opened(), Some(Opened::Approved(_))), "{:?}", ada.joining.trouble());
    assert_eq!(home.trusted(), [studio.fingerprint()]);

    // It reaches the other machine, and isn't in the fleet for that.
    let instance = home.ask(|tender| async move { tender.identity().await.unwrap() });
    let reachable = TrustedInstance { key: instance.key, name: "kiwi".into(), route: Some(PeerRoute::local(instance.peer_socket)) };
    let _: serde_json::Value = studio.post(TRUSTED, &reachable);
    grace.until("the other machine", |joining| joining.joins()[0].reached);
    home.publish("flotilla/http/another/kiwi");
    home.publish("cleat/default");
    assert_eq!((grace.stage(), grace.joining.take_door()), (Stage::Waiting, None));

    // It is once the fleet lets it in, and the door is given once.
    let door = home.publish("flotilla/http/lab/kiwi");
    grace.until("the fleet", |joining| joining.joins()[0].stage == Stage::In);
    assert_eq!(grace.joining.take_door(), Some(door.clone()));
    grace.restart();
    assert_eq!((grace.stage(), grace.joining.joins()[0].door()), (Stage::In, door.as_str()));
    assert_eq!(grace.joining.take_door(), None);

    // Joined again by another invite, it is in it once, as it joined last.
    let (again, _) = grace.replies(&home.invite(&LAB));
    grace.joining.compared(&again, true);
    grace.answered();
    let _: serde_json::Value = studio.post(TRUSTED, &reachable);
    grace.until("the fleet again", |joining| joining.joins().iter().all(|join| join.stage == Stage::In));
    assert_eq!(grace.joining.joins().iter().map(|join| join.reply.link.as_str()).collect::<Vec<_>>(), [again.as_str()]);
    grace.joining.leave("tender/other:flotilla/http/lab/kiwi");
    assert_eq!(grace.joining.joins().len(), 1);
    grace.joining.leave(&door);
    grace.restart();
    assert!(grace.joining.joins().is_empty());

    let idle = allocations(|| assert!((0..1000).all(|_| !ada.joining.poll())));
    println!("1000 idle frames: {idle} allocations");
    assert_eq!(idle, 0);
}

#[test]
fn a_number_that_differs_lets_nobody_in_on_either_side() {
    let (home, studio) = (Node::start(), Node::start());
    let (mut ada, mut grace) = (Person::at(&home), Person::at(&studio));
    let (reply, _) = grace.replies(&home.invite(&LAB));
    ada.opens(&reply);
    ada.joining.answer(false);
    grace.joining.compared(&reply, false);
    assert!(matches!(ada.joining.opened(), Some(Opened::TurnedAway(_))));
    assert!(matches!(grace.joining.opened(), Some(Opened::NotJoined(_))));
    // Nor by saying it after all.
    ada.joining.answer(true);
    grace.joining.compared(&reply, true);
    assert!(!ada.joining.busy() && !grace.joining.busy());
    grace.restart();
    assert!(grace.joining.joins().is_empty());
    assert_eq!((home.trusted().len(), studio.trusted().len()), (0, 0));
}

#[test]
fn what_cant_be_opened_says_why() {
    let node = Node::start();
    let mut ada = Person::at(&node);
    let long = "1".repeat(13);
    let no_fleet = node.invite(&[]).link;
    let digits = node.invite(&[("fleet", &long)]).link;
    let mut damaged = node.invite(&LAB).link;
    damaged.truncate(damaged.len() - 9);
    for (message, why) in [
        ("hello", "isn't an invite or a reply"),
        (&no_fleet, "names no fleet"),
        (&digits, "too many digits"),
        (&damaged, "damaged or was cut short"),
    ] {
        ada.joining.open(message);
        ada.answered();
        assert!(ada.joining.trouble().contains(why), "{why}: {}", ada.joining.trouble());
        assert_eq!(ada.joining.opened(), None);
    }
    // A name no fleet takes is refused before Tender is asked.
    ada.opens(&node.invite(&LAB).link);
    ada.joining.join("Grace Hopper", "Studio");
    assert!(!ada.joining.busy() && ada.joining.trouble().contains("a-z"));
    // With no Tender it says so.
    drop(node);
    ada.joining.open("tender://invite/1/abc");
    ada.answered();
    assert!(ada.joining.trouble().contains("No Tender runs"), "{}", ada.joining.trouble());
}
