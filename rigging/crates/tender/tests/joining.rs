//! Joining by an invite and a reply, through the commands two people run, over
//! a real sshd. Each side has a home and a Tender of its own.
#![cfg(target_os = "linux")]

#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "common/local.rs"]
mod local;
#[allow(dead_code)]
#[path = "common/node.rs"]
mod node;
#[path = "common/ssh.rs"]
mod ssh_fixture;

use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use node::{Node, eventually};
use rigging_ssh::Target;
use serde::de::DeserializeOwned;
use serde_json::from_slice;
use ssh_fixture::Sshd;
use tempfile::TempDir;
use tender::{
    BindingState, PublicKey, PublicationId,
    api::{self, Invite, Parts, Reply, TrustedMember},
    invite::{self, Message},
    paths,
    ssh::Identity,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy, split},
    net::{UnixListener, UnixStream},
    process::Command,
    spawn,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(15);
const TENDER: &str = env!("CARGO_BIN_EXE_tender");
const KEPT: &str = "# someone else's line\n";

/// `home` is in the fabric and is reached through `sshd`; `mac` joins it.
struct Two {
    sshd: Sshd,
    home: Node,
    mac: Node,
    accounts: TempDir,
}

impl Two {
    async fn start() -> Self {
        let sshd = Sshd::start().await;
        let accounts = local::private_root("tj-");
        let account = |name: &str| {
            let path = accounts.path().join(name);
            fs::create_dir(&path).expect("home directory");
            path
        };
        let (home, mac) = (account("home"), account("mac"));
        symlink(sshd.directory.path(), home.join(".ssh")).expect("the directory sshd reads");
        fs::write(sshd.directory.path().join("authorized_keys"), KEPT).expect("authorized_keys");
        let Target::Pinned { user, .. } = &sshd.target else { panic!("pinned fixture") };
        let env = |home: PathBuf| vec![("HOME".into(), home.to_str().expect("path").into()), ("USER".into(), user.clone())];
        let (home, mac) = (Node::start_with("", env(home)).await, Node::start_with("", env(mac)).await);
        Self { sshd, home, mac, accounts }
    }

    fn authorized_keys(&self) -> String {
        fs::read_to_string(self.sshd.directory.path().join("authorized_keys")).expect("authorized_keys")
    }

    /// An SSH key that is neither side's.
    fn another_key(&self) -> String {
        let key = fs::read_to_string(self.sshd.directory.path().join("client.pub")).expect("public key");
        key.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
    }

    async fn invite(&self) -> Invite {
        let Target::Pinned { port, host_key, .. } = &self.sshd.target else { panic!("pinned fixture") };
        let address = format!("127.0.0.1:{port}");
        json(&self.home, &["invite", &address, "--name", "home", "--host-key", host_key, "--part", "flotilla=lab"]).await
    }

    async fn open(&self, invite: &str) -> Reply {
        json(&self.mac, &["join", invite, "--name", "Ada's Mac", "--part", "flotilla=ada"]).await
    }

    /// Neither side trusts anyone and no key has been let in.
    async fn nobody_admitted(&self) {
        for node in [&self.home, &self.mac] {
            assert_eq!(trusted(node).await, []);
        }
        assert_eq!(self.authorized_keys(), KEPT);
    }
}

async fn json<T: DeserializeOwned>(node: &Node, args: &[&str]) -> T {
    from_slice(&node.cli(&[&["--json"], args].concat()).await.stdout).expect("JSON")
}

async fn trusted(node: &Node) -> Vec<TrustedMember> {
    node.control.get(api::TRUSTED).await.expect("trusted")
}

async fn refused(node: &Node, args: &[&str]) -> String {
    let output = node.run(args).await;
    assert!(!output.status.success(), "tender {args:?} went through");
    String::from_utf8(output.stderr).expect("UTF-8")
}

fn bytes(key: &PublicKey) -> [u8; 32] {
    let byte = |pair| u8::from_str_radix(str::from_utf8(pair).expect("ASCII"), 16).expect("hex");
    key.0.as_bytes().chunks(2).map(byte).collect::<Vec<_>>().try_into().expect("32 bytes")
}

// One message each way, each side's person comparing one number, and the
// machine that joined uses what the other publishes. Removing it closes what
// it has open and leaves nothing of it, and nothing else is touched.
#[tokio::test]
async fn an_invite_and_a_reply_join_a_machine_until_it_is_removed() {
    let two = Two::start().await;
    let id = PublicationId::new("vessel/1", "cleat/default");
    let service = two.home.endpoint("echo");
    let listener = UnixListener::bind(&service).expect("echo service");
    let _echo = spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            spawn(async move {
                let (mut reader, mut writer) = split(stream);
                let _ = copy(&mut reader, &mut writer).await;
            });
        }
    });
    two.home.cli(&["publish", "vessel/1", "cleat/default", "--label", "cleat", "--endpoint", service.to_str().expect("path")]).await;

    let invite = two.invite().await;
    let seen: Invite = two.mac.control.post(api::READ_INVITE, &api::ReadInvite { invite: invite.link.clone() }).await.expect("read");
    assert_eq!(seen, invite);
    assert!(!two.mac.root.path().join("state/ssh_key").exists(), "looking at an invite makes no key");
    let opened = two.open(&invite.link).await;
    assert_eq!(opened.invite, invite, "what the new machine's person sees of the invite");
    // Read, not approved: the same things, and the same number.
    let read: Reply = json(&two.home, &["approve", &opened.link]).await;
    assert_eq!(read, opened);
    assert_eq!((read.name.as_str(), &read.fingerprint), ("Ada's Mac", &two.mac.instance.fingerprint));
    assert_eq!((&invite.parts["flotilla"], &read.parts["flotilla"]), (&"lab".to_owned(), &"ada".to_owned()));
    two.nobody_admitted().await;
    assert!(refused(&two.home, &["approve", &opened.link]).await.contains(&read.check), "a person is shown the number");
    two.nobody_admitted().await;

    two.mac.cli(&["join", "--check", &read.check]).await;
    // Twice, as after an answer that got lost.
    for _ in 0..2 {
        two.home.cli(&["approve", &opened.link, "--check", &opened.check, "--tender", TENDER]).await;
    }
    let fingerprint = &two.mac.instance.fingerprint.0;
    let line = two.authorized_keys().strip_prefix(KEPT).expect("the other line stays").to_owned();
    let expected = format!(
        "restrict,command=\"env TENDER_ROOT={} {TENDER} bridge\" {} Ada's Mac tender:{fingerprint}@{}\n",
        two.home.root.path().display(),
        opened.ssh_key,
        &two.home.instance.fingerprint.0[..16]
    );
    assert_eq!(line, expected);

    eventually("the new machine binds home's publication", || async {
        two.mac.binding(&id).await.is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }))
    })
    .await;
    let mut held = UnixStream::connect(paths::binding_path(&two.mac.runtime(), &id)).await.expect("Binding");
    held.write_all(b"hello").await.expect("write");
    let mut back = [0; 5];
    timeout(DEADLINE, held.read_exact(&mut back)).await.expect("echo in time").expect("echo");
    assert_eq!(&back, b"hello");

    two.home.cli(&["trust", "remove", fingerprint]).await;
    assert_eq!(timeout(DEADLINE, held.read(&mut [0])).await.expect("the held stream ends").unwrap_or(0), 0);
    assert_eq!(trusted(&two.home).await, []);
    assert_eq!(two.authorized_keys(), KEPT);
    let Target::Pinned { port, user, .. } = &two.sshd.target else { panic!("pinned fixture") };
    let ssh = Command::new("ssh")
        .args(["-F", "none", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null"])
        .args(["-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none", "-i"])
        .arg(two.mac.root.path().join("state/ssh_key"))
        .args(["-p", &port.to_string(), &format!("{user}@127.0.0.1")])
        .output();
    let ssh = timeout(DEADLINE, ssh).await.expect("ssh in time").expect("ssh");
    assert!(String::from_utf8_lossy(&ssh.stderr).contains("Permission denied"), "{ssh:?}");
    assert!(refused(&two.home, &["trust", "remove", fingerprint]).await.contains("not_member"));
}

// An invite whose keys and address were swapped on its way leads the new
// machine to someone else. It trusts them only if its person says the numbers
// match, and they don't, whatever is done to the reply on its way back.
#[tokio::test]
async fn an_altered_invite_admits_nobody_on_either_side() {
    let two = Two::start().await;
    let thief = Identity::generate();
    let invite = two.invite().await;
    let sent = Message::<invite::Invite>::read(&invite.link).expect("invite");
    let altered = |address: &str, host_key: &str, key: &[u8; 32], parts: Parts| {
        Message::invite("home".into(), address.into(), host_key.into(), key, parts).expect("altered").link()
    };
    let own = &sent.says;
    let other_key = two.another_key();
    let invites = [
        altered("fleet@thief.example:22", &other_key, &thief.key_bytes(), own.parts.clone()),
        altered(&own.address, &own.host_key, &thief.key_bytes(), own.parts.clone()),
        altered(&own.address, &own.host_key, &thief.key_bytes(), Parts::from([("flotilla".into(), "other".into())])),
    ];
    for altered in invites {
        let opened = two.open(&altered).await;
        assert_ne!(opened.invite.fingerprint, two.home.instance.fingerprint);
        // Passed on as it is, home sees at once that it answers another invite.
        assert!(refused(&two.home, &["approve", &opened.link, "--check", &opened.check]).await.contains("unknown_invite"));
        // Made to answer home's own invite, with the new machine's real keys.
        let forged = Message::reply(&sent, opened.name.clone(), &bytes(&opened.key), opened.ssh_key.clone(), opened.parts.clone());
        let forged = forged.expect("reply").link();
        let read: Reply = json(&two.home, &["approve", &forged]).await;
        assert_eq!(read.fingerprint, two.mac.instance.fingerprint);
        assert_ne!(read.check, opened.check);
        assert!(refused(&two.home, &["approve", &forged, "--check", &opened.check]).await.contains("check_mismatch"));
        assert!(refused(&two.mac, &["join", "--check", &read.check]).await.contains("check_mismatch"));
        two.nobody_admitted().await;
    }
}

// The same for a reply altered on its way, or sent by someone else who came
// by the invite: what is approved is what the new machine's person can see.
#[tokio::test]
async fn an_altered_reply_admits_nobody() {
    let two = Two::start().await;
    let invite = two.invite().await;
    let sent = Message::<invite::Invite>::read(&invite.link).expect("invite");
    let opened = two.open(&invite.link).await;
    let thief = Identity::generate();
    let thiefs = two.another_key();
    for (tender_key, ssh_key) in [(thief.key_bytes(), &thiefs), (bytes(&opened.key), &thiefs), (thief.key_bytes(), &opened.ssh_key)] {
        let altered = Message::reply(&sent, opened.name.clone(), &tender_key, ssh_key.clone(), opened.parts.clone()).expect("reply").link();
        let read: Reply = json(&two.home, &["approve", &altered]).await;
        assert_eq!(read.name, opened.name, "it says it is the new machine");
        assert_ne!(read.check, opened.check);
        assert!(refused(&two.home, &["approve", &altered, "--check", &opened.check]).await.contains("check_mismatch"));
        assert!(refused(&two.mac, &["join", "--check", &read.check]).await.contains("check_mismatch"));
        two.nobody_admitted().await;
    }
}

// Each of the two changes is made to fail in turn. Neither stays without the
// other, and what an earlier approval left is put back.
#[tokio::test]
async fn approving_does_both_or_neither() {
    let two = Two::start().await;
    let invite = two.invite().await;
    let opened = two.open(&invite.link).await;
    let approve = ["approve", &opened.link, "--check", &opened.check, "--tender", TENDER];
    let fingerprint = two.mac.instance.fingerprint.0.as_str();
    let (directory, aside) = (two.accounts.path().join("home/.ssh"), two.accounts.path().join("home/aside"));
    // A plain file where `.ssh` should be can be neither read nor written into.
    let block = || {
        fs::rename(&directory, &aside).expect("aside");
        fs::write(&directory, "").expect("in the way");
    };
    let unblock = || {
        fs::remove_file(&directory).expect("out of the way");
        fs::rename(&aside, &directory).expect("back");
    };
    block();
    assert!(refused(&two.home, &approve).await.contains("nothing was changed"));
    unblock();
    two.nobody_admitted().await;

    let group = two.home.root.path().join("config/trusted.toml");
    fs::create_dir(&group).expect("in the way");
    assert!(refused(&two.home, &approve).await.contains("storage"));
    two.nobody_admitted().await;
    fs::remove_dir(&group).expect("out of the way");

    two.home.cli(&approve).await;
    let (members, lines) = (trusted(&two.home).await, two.authorized_keys());
    let again = json::<Reply>(&two.mac, &["join", &invite.link, "--name", "Another name"]).await;
    fs::remove_file(&group).expect("the group's file");
    fs::create_dir(&group).expect("in the way");
    refused(&two.home, &["approve", &again.link, "--check", &again.check, "--tender", TENDER]).await;
    assert_eq!((trusted(&two.home).await, two.authorized_keys()), (members, lines));
    fs::remove_dir(&group).expect("out of the way");

    // Removing shuts the machine out even when its line can't be taken out,
    // says so, and finishes when it is run again.
    block();
    assert!(refused(&two.home, &["trust", "remove", fingerprint]).await.contains("line_stays"));
    assert_eq!(trusted(&two.home).await, []);
    unblock();
    two.home.cli(&["trust", "remove", fingerprint]).await;
    two.nobody_admitted().await;
}

/// Runs a command in a terminal of its own, and types `answer`.
async fn in_a_terminal(node: &Node, account: &Path, command: &str, answer: &str) -> String {
    let mut script = Command::new("script")
        .args(["-qec", &format!("{TENDER} {command}"), "/dev/null"])
        .env("TENDER_ROOT", node.root.path())
        .env("HOME", account)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("script");
    let mut stdin = script.stdin.take().expect("stdin");
    stdin.write_all(format!("{answer}\n").as_bytes()).await.expect("answer");
    let output = timeout(DEADLINE, script.wait_with_output()).await.expect("answered in time").expect("script");
    drop(stdin);
    String::from_utf8(output.stdout).expect("UTF-8")
}

// At a terminal each person sees the one number and answers. Only `y` goes on,
// and what the other side wrote can't show a number of its own.
#[tokio::test]
async fn each_person_is_asked_at_a_terminal() {
    let two = Two::start().await;
    let (home, mac) = (two.accounts.path().join("home"), two.accounts.path().join("mac"));
    let invite = two.invite().await;
    let fake = "1111 2222 3333 4444 5555 6666";
    assert!(refused(&two.mac, &["join", &invite.link, "--name", &format!("Mac {fake}")]).await.contains("at most 12"));
    let numbers = |shown: &str| -> Vec<String> {
        let digits = |line: &str| line.chars().filter(char::is_ascii_digit).count();
        let shown = shown.lines().filter(|line| digits(line) == 24 && !line.contains("://"));
        shown.map(|line| line.trim().rsplit("  ").next().expect("a number").to_owned()).collect()
    };

    let join = format!("join {} --name Mac --part 'flotilla={fake}'", invite.link);
    for (answer, trusts) in [("n", 0), ("", 0), ("y", 1)] {
        let shown = in_a_terminal(&two.mac, &mac, &join, answer).await;
        assert_eq!(numbers(&shown).len(), 1, "{shown}");
        assert_eq!(trusted(&two.mac).await.len(), trusts, "{shown}");
        let reply = shown.split_whitespace().find(|word| word.starts_with("tender://reply/")).expect("the reply");
        let refused = in_a_terminal(&two.home, &home, &format!("approve {reply}"), "n").await;
        assert_eq!(numbers(&refused), numbers(&shown), "{refused}");
        assert!(!refused.contains(fake) && refused.contains("a part for flotilla"), "{refused}");
        assert_eq!((trusted(&two.home).await, two.authorized_keys().as_str()), (Vec::new(), KEPT));
        if trusts == 1 {
            in_a_terminal(&two.home, &home, &format!("approve {reply} --tender {TENDER}"), "y").await;
            assert_eq!(trusted(&two.home).await.len(), 1);
        }
    }
}
