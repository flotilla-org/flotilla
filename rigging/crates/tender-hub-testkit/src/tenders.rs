//! Real Tenders, and a program with none beside it, that reach each other only
//! through the hub.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rigging_process::EnvVars;
use rigging_stream::{ByteStream, local::LocalListener};
use tempfile::TempDir;
use tender::daemon::{Daemon, Paths};
use tender_client::{
    Opener, Tender, TenderControl,
    hub::{Hub, HubAddress, Members, TokioPlatform},
};
use tender_types::{
    Fingerprint, Label, PublicationId, Scope,
    api::{HubState, PeerRoute, PublishEndpoint, SetHub, TrustedInstance},
    protection::{Carrier, Protection},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    runtime::Builder,
    spawn,
    sync::watch,
    time::timeout,
};

use super::{ATTIC, CELLAR, IPAD, key, secret, settings};

pub(super) const FLEET: &str = "tenders";
const APP: u8 = 4;
/// Far beyond what any step needs. It only says that one hangs.
const HANGS: Duration = Duration::from_secs(120);

/// An address that stays, in front of a hub that starts again at another.
struct FrontDoor {
    address: String,
    hub: watch::Sender<String>,
}

impl FrontDoor {
    async fn of(hub: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = listener.local_addr().expect("its address").to_string();
        let (hub, at) = watch::channel(hub.to_owned());
        spawn(async move {
            while let Ok((mut from, _)) = listener.accept().await {
                let mut at = at.clone();
                spawn(async move {
                    let hub = at.borrow_and_update().clone();
                    let Ok(mut to) = TcpStream::connect(hub).await else { return };
                    tokio::select! {
                        _ = copy_bidirectional(&mut from, &mut to) => {}
                        _ = at.changed() => {}
                    }
                });
            }
        });
        Self { address, hub }
    }
}

struct Root<'a>(&'a Path);

impl EnvVars for Root<'_> {
    fn get(&self, key: &str) -> Option<String> {
        (key == "TENDER_ROOT").then(|| self.0.to_string_lossy().into_owned())
    }
}

/// A Tender that has an echo to offer.
struct Node {
    who: u8,
    control: TenderControl,
    tender: Tender,
    _daemon: Daemon,
    _root: TempDir,
}

fn echo_of(who: u8) -> PublicationId {
    PublicationId { scope: Scope(format!("vessel/{who}")), name: "echo".into() }
}

fn endpoint(root: &Path) -> PathBuf {
    #[cfg(unix)]
    return root.join("echo");
    #[cfg(windows)]
    return PathBuf::from(format!(r"\\.\pipe\hub-echo-{}", root.file_name().expect("a name").to_string_lossy()));
}

/// Written before the daemon starts, so that its key is one that the hub's settings name.
fn write_key(state: &Path, who: u8) -> io::Result<()> {
    fs::create_dir_all(state)?;
    let file = state.join("identity");
    fs::write(&file, secret(FLEET, who))?;
    #[cfg(unix)]
    {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        fs::set_permissions(&file, Permissions::from_mode(0o600))?;
    }
    Ok(())
}

impl Node {
    async fn start(who: u8) -> Self {
        let root = tempfile::Builder::new().prefix("hub-").tempdir().expect("a directory");
        let paths = Paths::from_env(&Root(root.path())).expect("its paths");
        write_key(&paths.state, who).expect("its key");
        let daemon = Daemon::start(paths.clone()).await.expect("a Tender");
        assert_eq!(daemon.instance().fingerprint, print(who));
        let control = TenderControl::open(&paths.runtime).expect("its control socket");
        let endpoint = endpoint(root.path());
        let mut listener = LocalListener::bind(&endpoint).expect("a service");
        spawn(async move {
            while let Ok(mut stream) = listener.accept().await {
                spawn(async move {
                    let mut bytes = [0; 1024];
                    while let Ok(read @ 1..) = stream.read(&mut bytes).await {
                        if stream.write_all(&bytes[..read]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let publish = PublishEndpoint {
            id: echo_of(who),
            label: Label("raw".into()),
            display: String::new(),
            endpoint,
            audience: None,
            needs_caller: false,
        };
        control.publish(&publish).await.expect("published");
        Self { who, control, tender: Tender::at(&paths.runtime).expect("its client"), _daemon: daemon, _root: root }
    }

    async fn trust(&self, who: u8, hub: Option<&HubAddress>) {
        let route = hub.cloned().map(PeerRoute::hub);
        let member = TrustedInstance { key: key(FLEET, who).public_key(), name: who.to_string(), route };
        self.control.trust(&member).await.expect("trusted");
    }

    async fn is_home(&self, address: &HubAddress, homes: &[u8], devices: &[u8]) {
        let prints = |who: &[u8]| who.iter().map(|who| print(*who)).collect();
        let members = Members { homes: prints(homes), devices: prints(devices) };
        self.control.set_hub(&SetHub { address: address.clone(), members }).await.expect("set");
    }

    /// Its answer comes after all that the hub said before.
    async fn let_back(&self, who: u8) {
        self.control.let_back(&print(who)).await.expect("let back");
    }

    async fn kept_out(&self) -> BTreeSet<Fingerprint> {
        let status = self.control.hub().await.expect("answered").expect("a home");
        assert_eq!((status.state, status.told), (HubState::Connected, true));
        status.kept_out
    }

    /// A stream to the echo of `who`, once there can be one.
    async fn open(&self, who: u8) -> Echo {
        open(&self.tender, self.who, who).await
    }
}

fn print(who: u8) -> Fingerprint {
    key(FLEET, who).fingerprint()
}

/// Tries again at each change that `tender` tells of.
async fn open(tender: &Tender, from: u8, to: u8) -> Echo {
    let (opener, mut changes): (Opener, _) = (tender.publication(echo_of(to)), tender.watch());
    let opening = async {
        loop {
            if let Ok(connection) = opener.connect().await {
                let mut echo = Echo(connection.stream);
                if echo.answers().await {
                    through_a_hub(&connection.protection);
                    return echo;
                }
            }
            changes.next().await.expect("it goes on");
        }
    };
    timeout(HANGS, opening).await.unwrap_or_else(|_| panic!("{from} can't open what {to} offers"))
}

/// Nothing that came through a hub may pass for private.
fn through_a_hub(protection: &Protection) {
    assert_eq!(protection.end_to_end, Some(false));
    assert!(protection.path.iter().flatten().any(|link| link.carrier == Some(Carrier::Hub)), "{protection:?}");
}

struct Echo(ByteStream);

impl Echo {
    async fn answers(&mut self) -> bool {
        let mut answer = [0; 5];
        self.0.write_all(b"hello").await.is_ok() && self.0.read_exact(&mut answer).await.is_ok() && &answer == b"hello"
    }

    /// Nothing is asked of it: whoever closed it did.
    async fn is_closed(mut self) {
        let read = timeout(HANGS, self.0.read(&mut [0])).await.expect("it is closed");
        assert!(!matches!(read, Ok(1..)));
    }
}

/// One [`Hub`] that two runtimes use, on threads of their own. The first dials
/// first and ends while the second has a stream.
fn an_app_with_two_runtimes(address: HubAddress) {
    let runtime = || Builder::new_current_thread().enable_all().build().expect("a runtime");
    let platform = Arc::new(TokioPlatform::new().expect("sockets"));
    let hub = Hub::new(address, key(FLEET, APP), platform);
    let (first, second) = (runtime(), runtime());
    let tender = hub.machine(&print(ATTIC));
    let held = first.block_on(open(&tender, APP, ATTIC));
    let other = tender.clone();
    let mut second = std::thread::spawn(move || {
        let echo = second.block_on(open(&other, APP, ATTIC));
        (second, echo)
    })
    .join()
    .expect("the second");
    drop((first, tender));
    assert!(second.0.block_on(second.1.answers()));
    // Nor does a stream depend on the runtime that it was opened on.
    let mut held = held;
    assert!(second.0.block_on(held.answers()));
    let mut watch = hub.watch([print(ATTIC)]);
    drop(hub);
    assert_eq!(second.0.block_on(watch.next()), Some(Ok([print(ATTIC)].into())));
}

/// `restart` starts the hub again with the store it had, and gives its new address.
pub async fn tenders(address: &str, mut restart: impl AsyncFnMut() -> String) {
    let door = FrontDoor::of(address).await;
    let place = settings().place_of(&print(ATTIC)).expect("named").clone();
    let hub = &HubAddress::new(&format!("http://{}", door.address), &place).expect("an address");
    let (attic, cellar, ipad) = (Node::start(ATTIC).await, Node::start(CELLAR).await, Node::start(IPAD).await);
    for (node, others) in [(&attic, [CELLAR, IPAD]), (&cellar, [ATTIC, IPAD]), (&ipad, [ATTIC, CELLAR])] {
        for other in others {
            // Nobody can dial the device, which is connected to homes alone.
            node.trust(other, (other != IPAD).then_some(hub)).await;
        }
    }
    attic.trust(APP, None).await;

    println!("a home and a device open what the other offers");
    attic.is_home(hub, &[ATTIC, CELLAR], &[IPAD, APP]).await;
    let mut to_ipad = attic.open(IPAD).await;
    let mut to_attic = ipad.open(ATTIC).await;

    println!("a key that is taken out is closed at once, and an older list doesn't let it in");
    attic.is_home(hub, &[ATTIC, CELLAR], &[APP]).await;
    to_ipad.is_closed().await;
    to_attic.is_closed().await;
    cellar.is_home(hub, &[ATTIC, CELLAR], &[IPAD, APP]).await;
    (to_ipad, to_attic) = {
        // Two homes, and so this one is connected and has told the hub its list.
        let mut to_cellar = attic.open(CELLAR).await;
        assert!(to_cellar.answers().await);
        cellar.let_back(ATTIC).await;
        assert_eq!(cellar.kept_out().await, [print(IPAD)].into());
        println!("a person lets it back, and the device returns by itself");
        cellar.let_back(IPAD).await;
        (attic.open(IPAD).await, ipad.open(ATTIC).await)
    };
    assert_eq!(cellar.kept_out().await, BTreeSet::new());
    assert!(to_ipad.answers().await && to_attic.answers().await);

    println!("a program with no Tender beside it uses one hub from two runtimes");
    let app = hub.clone();
    tokio::task::spawn_blocking(move || an_app_with_two_runtimes(app)).await.expect("the app");

    println!("all come back after the hub started again");
    door.hub.send_replace(restart().await);
    to_ipad.is_closed().await;
    to_attic.is_closed().await;
    for (from, to) in [(&attic, IPAD), (&ipad, ATTIC), (&attic, CELLAR), (&cellar, ATTIC), (&ipad, CELLAR)] {
        assert!(from.open(to).await.answers().await);
    }
}
