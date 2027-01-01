// Shared with tests/daemon.rs, which uses the rest of it.
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "common/local.rs"]
mod local;
#[allow(dead_code)]
#[path = "common/node.rs"]
mod node;
#[cfg(unix)]
#[path = "common/ssh.rs"]
mod ssh_fixture;

#[cfg(windows)]
use std::env;
#[cfg(unix)]
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
};
#[cfg(target_os = "linux")]
use std::{fs::Permissions, os::unix::fs::PermissionsExt, time::Duration};

use std::path::Path;

use local::{echo, present, refused_promptly, round_trip};
use node::{Node, eventually};
#[cfg(any(target_os = "linux", windows))]
use serde_json::from_slice;
use tender::{
    BindingState, Incoming, Label, PublicationId, PublishRequest, Route, Scope, Session, Tender, UnavailableReason,
    api::{self, BindingEntry, Diagnostics, PeerState},
    paths::{self, binding_path},
    ssh::{Identity, SshTender},
};
#[cfg(target_os = "linux")]
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};
use tokio::{
    io::{copy, split},
    process::Command,
    spawn,
};

// Two daemons on one machine with paired keys: a publication on one is bound
// on the other at the computed path, reaches an ordinary Unix-socket service,
// turns unavailable when withdrawn, follows a granted takeover in place, and
// an instance outside the Trusted Group is refused.
#[tokio::test]
async fn bindings_follow_publications_between_paired_daemons() {
    let helper = Identity::generate();
    let a = Node::start(&format!("[[grant]]\ngrantee = \"{}\"\nscope = \"vessel/7\"\n", helper.fingerprint().0)).await;
    let b = Node::start("").await;
    a.trust(&b).await;
    b.trust(&a).await;

    let service = a.endpoint("echo.sock");
    let _echo = echo(&service);
    let id = PublicationId::new("vessel/7", "echo/main");
    a.cli(&["publish", "vessel/7", "echo/main", "--label", "echo", "--display", "Echo", "--endpoint", service.to_str().expect("path")])
        .await;

    // The Binding appears on B at the path any client computes.
    let path = paths::binding_path(&b.runtime(), &id);
    let computed = b.cli(&["path", "vessel/7", "echo/main"]).await;
    assert_eq!(String::from_utf8(computed.stdout).expect("path").trim(), path.to_str().expect("path"));
    eventually("B binds A's publication", || async {
        b.binding(&id).await.is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }))
    })
    .await;
    let binding = b.binding(&id).await.expect("binding");
    assert_eq!((binding.local_endpoint.as_path(), &binding.label), (path.as_path(), &Label("echo".into())));
    assert_eq!(binding.state, BindingState::Available { route: Route { instance: a.instance.fingerprint.clone(), via: None } });
    assert!(round_trip(&path, b"through the binding").await, "the echo service answers through B's Binding");

    // On its own machine the Binding is a link to the socket itself, or on
    // Windows a pipe that goes straight to it.
    let own = paths::binding_path(&a.runtime(), &id);
    #[cfg(unix)]
    eventually("A binds its own publication", || async { fs::read_link(&own).ok() == Some(service.clone()) }).await;
    #[cfg(windows)]
    eventually("A binds its own publication", || async { round_trip(&own, b"on its own machine").await }).await;
    #[cfg(unix)]
    let inode = fs::symlink_metadata(&path).expect("binding socket").ino();

    // Withdrawal turns the Binding unavailable, and connects fail promptly.
    a.cli(&["withdraw", "vessel/7", "echo/main"]).await;
    eventually("withdrawal reaches B", || async {
        b.binding(&id)
            .await
            .is_some_and(|binding| matches!(binding.state, BindingState::Unavailable { reason: UnavailableReason::Withdrawn, .. }))
    })
    .await;
    assert!(refused_promptly(&path).await, "an unavailable Binding refuses or closes at once");
    #[cfg(unix)]
    eventually("A's own link gives way to a refusing listener", || async {
        fs::symlink_metadata(&own).is_ok_and(|metadata| metadata.file_type().is_socket())
    })
    .await;
    #[cfg(windows)]
    eventually("A's own Binding refuses", || async { refused_promptly(&own).await }).await;
    assert!(refused_promptly(&own).await, "the withdrawn service is not reachable through its old link");

    // A helper granted the scope takes over; B's Binding follows in place.
    let client = SshTender::new(a.instance.peer_socket.clone(), a.instance.fingerprint.clone(), vec![helper.clone()]).expect("helper");
    let session = Session { caller: helper.fingerprint(), pinned_host: a.instance.fingerprint.clone(), via: None };
    let request = PublishRequest { id: id.clone(), label: Label("echo".into()), display: "Echo, taken over".into(), audience: None };
    let mut published = client.publish(&session, request).await.expect("granted takeover");
    let serving = spawn(async move {
        while let Some(Incoming { mut stream, .. }) = published.incoming.recv().await {
            spawn(async move {
                let (mut reader, mut writer) = split(&mut stream);
                let _ = copy(&mut reader, &mut writer).await;
            });
        }
    });
    eventually("B follows the takeover", || async {
        b.binding(&id)
            .await
            .is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }) && binding.display == "Echo, taken over")
    })
    .await;
    #[cfg(unix)]
    assert_eq!(fs::symlink_metadata(&path).expect("binding socket").ino(), inode, "the Binding is not recreated");
    assert!(round_trip(&path, b"to the new publisher").await);
    serving.abort();

    // An instance outside A's Trusted Group follows A but is refused.
    let outsider = Node::start("").await;
    outsider.trust(&a).await;
    eventually("A refuses the outsider", || async {
        let diagnostics: Diagnostics = outsider.control.get(api::DIAGNOSTICS).await.expect("diagnostics");
        diagnostics.peers.iter().any(|peer| matches!(&peer.state, PeerState::Unreachable { reason } if reason.contains("Denied")))
    })
    .await;
    assert!(outsider.binding(&id).await.is_none());
    assert!(!present(&paths::binding_path(&outsider.runtime(), &id)));
}

// A Binding follows its identity from one instance to another, as a vessel
// does when it moves host: when the first publisher's copy is withdrawn, the
// Binding takes the route through the second, keeping its Local Endpoint.
#[tokio::test]
async fn binding_moves_between_instances_publishing_one_identity() {
    let first = Node::start("").await;
    let second = Node::start("").await;
    let viewer = Node::start("").await;
    for host in [&first, &second] {
        host.trust(&viewer).await;
        viewer.trust(host).await;
    }
    let id = PublicationId::new("vessel/9", "http/5173");
    let publish = |node: &Node, service: &Path| {
        let args =
            ["publish", "vessel/9", "http/5173", "--label", "http", "--endpoint", service.to_str().expect("path")].map(str::to_owned);
        let root = node.root.path().to_owned();
        async move {
            let output = Command::new(env!("CARGO_BIN_EXE_tender")).args(&args).env("TENDER_ROOT", &root).output().await.expect("CLI");
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
    };
    let old = first.endpoint("old.sock");
    let new = second.endpoint("new.sock");
    let _old = echo(&old);
    let _new = echo(&new);
    publish(&first, &old).await;
    let path = paths::binding_path(&viewer.runtime(), &id);
    let carried_by = |node: &Node| {
        let instance = node.instance.fingerprint.clone();
        move |binding: Option<BindingEntry>| {
            binding.is_some_and(|binding| matches!(binding.state, BindingState::Available { route } if route.instance == instance))
        }
    };
    eventually("viewer binds the first host's copy", || async { carried_by(&first)(viewer.binding(&id).await) }).await;
    #[cfg(unix)]
    let inode = fs::symlink_metadata(&path).expect("binding").ino();
    publish(&second, &new).await;
    first.cli(&["withdraw", "vessel/9", "http/5173"]).await;
    eventually("viewer follows the identity to the second host", || async { carried_by(&second)(viewer.binding(&id).await) }).await;
    #[cfg(unix)]
    assert_eq!(fs::symlink_metadata(&path).expect("binding").ino(), inode);
    assert!(round_trip(&path, b"moved").await);
}

// Pairing exchanges keys over a working SSH destination once the far
// instance's fingerprint is confirmed: each side trusts the other's key. Only
// the near side can dial: it holds a link through one command over SSH, and each side follows the other over that one link, with no
// route back. A wrapper on PATH stands in for the operator's ssh_config,
// pointing the destination at a loopback sshd.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn pairing_over_ssh_binds_both_ways() {
    let sshd = ssh_fixture::Sshd::start().await;
    let alias = node::SshAlias::new(&sshd);
    let far = Node::start_with("", alias.env.clone()).await;
    let near = Node::start_with("", alias.env.clone()).await;
    let remote = format!("env TENDER_ROOT={} {}", far.root.path().display(), env!("CARGO_BIN_EXE_tender"));
    let pair = ["trust", "pair", "tender-peer", "--name", "far", "--as-name", "near", "--remote-tender", &remote];
    let unconfirmed = near.run(&pair).await;
    assert!(!unconfirmed.status.success(), "no terminal and no expected fingerprint");
    assert!(String::from_utf8_lossy(&unconfirmed.stderr).contains(&far.instance.fingerprint.0), "the fingerprint is shown");
    let wrong = near.run(&[&pair[..], &["--expect-fingerprint", &near.instance.fingerprint.0]].concat()).await;
    assert!(!wrong.status.success(), "a different instance answered");
    // A far side that refuses to trust this one leaves this one trusting
    // nothing either.
    let refusing = near.root.path().join("refusing-tender");
    fs::write(&refusing, format!("#!/bin/sh\ncase \"$*\" in *accept*) echo refused >&2; exit 1;; esac\nexec {remote} \"$@\"\n"))
        .expect("refusing tender");
    fs::set_permissions(&refusing, Permissions::from_mode(0o700)).expect("executable");
    let expect = ["--expect-fingerprint", &far.instance.fingerprint.0];
    let refused = near.run(&[&pair[..pair.len() - 1], &[refusing.to_str().expect("path")], &expect[..]].concat()).await;
    assert!(!refused.status.success(), "the far side refused");
    for node in [&far, &near] {
        let members: Vec<api::TrustedMember> = node.control.get(api::TRUSTED).await.expect("group");
        assert!(members.is_empty(), "nothing trusted unconfirmed or refused");
    }
    near.cli(&[&pair[..], &["--expect-fingerprint", &far.instance.fingerprint.0]].concat()).await;
    let far_members = far.cli(&["--json", "trust", "list"]).await;
    let far_members: Vec<api::TrustedMember> = from_slice(&far_members.stdout).expect("far's group");
    assert_eq!(
        (far_members.len(), &far_members[0].fingerprint, far_members[0].instance.name.as_str()),
        (1, &near.instance.fingerprint, "near")
    );
    assert_eq!(far_members[0].instance.route, None, "no route back");
    let near_members: Vec<api::TrustedMember> = near.control.get(api::TRUSTED).await.expect("near's group");
    let route = near_members[0].instance.route.clone().expect("route to far");
    assert_eq!((route.ssh.as_deref(), route.socket), (Some("tender-peer"), Some(far.instance.peer_socket.clone())));

    let service = far.root.path().join("echo.sock");
    let _echo = echo(&service);
    far.cli(&["publish", "vessel/3", "cleat/default", "--label", "cleat", "--endpoint", service.to_str().expect("path")]).await;
    let id = PublicationId::new("vessel/3", "cleat/default");
    eventually("near binds far's publication over SSH", || async {
        near.binding(&id).await.is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }))
    })
    .await;
    let path = paths::binding_path(&near.runtime(), &id);
    assert!(round_trip(&path, b"over ssh").await);
    let near_service = near.root.path().join("echo.sock");
    let _near_echo = echo(&near_service);
    near.cli(&["publish", "vessel/3", "http", "--label", "http", "--endpoint", near_service.to_str().expect("path")]).await;
    let back = PublicationId::new("vessel/3", "http");
    eventually("far binds near's publication over the link near dialed", || async {
        round_trip(&paths::binding_path(&far.runtime(), &back), b"the other way").await
    })
    .await;

    // Losing SSH makes the Binding unavailable in place; a fresh connection
    // restores it once SSH works again.
    alias.sever();
    eventually("the route loss reaches the Binding", || async {
        near.binding(&id)
            .await
            .is_some_and(|binding| matches!(binding.state, BindingState::Unavailable { reason: UnavailableReason::RouteUnavailable, .. }))
    })
    .await;
    assert!(refused_promptly(&path).await);
    alias.restore();
    eventually("a fresh connection restores the Binding", || async {
        near.binding(&id).await.is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }))
    })
    .await;
    assert!(round_trip(&path, b"after the outage").await);
}

// A Windows instance pairs over OpenSSH for Windows: each instance trusts the
// other, the far one has no route back, and the near one then binds what the
// far one publishes over the link it holds through `tender bridge` there.
// `TENDER_TEST_SSH` names an ssh_config destination that reaches this account
// on this machine, whose shell is a POSIX one, as CI provisions with Git Bash.
#[cfg(windows)]
#[tokio::test]
async fn pairing_over_ssh_trusts_both_ways() {
    let destination =
        env::var("TENDER_TEST_SSH").expect("TENDER_TEST_SSH: an SSH destination reaching this account here, with a POSIX shell");
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let far = Node::start("").await;
    let near = Node::start("").await;
    let remote = format!(
        "env TENDER_ROOT={} {}",
        quote(&far.root.path().to_string_lossy()),
        quote(&env!("CARGO_BIN_EXE_tender").replace('\\', "/"))
    );
    let pair = ["trust", "pair", &destination, "--name", "far", "--as-name", "near", "--remote-tender", &remote];
    near.cli(&[&pair[..], &["--expect-fingerprint", &far.instance.fingerprint.0]].concat()).await;
    let far_members: Vec<api::TrustedMember> = from_slice(&far.cli(&["--json", "trust", "list"]).await.stdout).expect("far's group");
    let near_members: Vec<api::TrustedMember> = from_slice(&near.cli(&["--json", "trust", "list"]).await.stdout).expect("near's group");
    assert_eq!(
        (far_members.len(), &far_members[0].fingerprint, far_members[0].instance.route.as_ref()),
        (1, &near.instance.fingerprint, None),
        "far trusts near, with no route back"
    );
    let route = near_members[0].instance.route.as_ref().expect("near's route to far");
    assert_eq!(
        (near_members.len(), &near_members[0].fingerprint, route.ssh.as_deref(), route.socket.as_ref()),
        (1, &far.instance.fingerprint, Some(destination.as_str()), Some(&far.instance.peer_socket)),
        "near trusts far, over SSH to its peer pipe"
    );
    let service = far.endpoint("echo");
    let _echo = echo(&service);
    far.cli(&["publish", "vessel/3", "cleat/default", "--label", "cleat", "--endpoint", service.to_str().expect("path")]).await;
    let path = paths::binding_path(&near.runtime(), &PublicationId::new("vessel/3", "cleat/default"));
    eventually("near reaches far's publication over SSH", || async { round_trip(&path, b"over ssh").await }).await;
}

// Instances with no link between them follow and connect to each other
// through one both link to, which nothing configures as a hub: A and C each
// trust B with a route, B trusts both with none, and A and C trust each
// other with none. Untrusting C closes its link at B.
#[tokio::test]
async fn bindings_reach_through_an_instance_both_link_to() {
    let (a, b, c) = (Node::start("").await, Node::start("").await, Node::start("").await);
    for (node, other) in [(&a, &c), (&c, &a)] {
        node.cli(&["trust", "add", &other.instance.key.0, "--name", "far"]).await;
    }
    for spoke in [&a, &c] {
        b.cli(&["trust", "add", &spoke.instance.key.0, "--name", "spoke"]).await;
        spoke.trust(&b).await;
    }
    let service = c.endpoint("echo.sock");
    let _echo = echo(&service);
    let id = PublicationId::new("vessel/8", "echo");
    c.cli(&["publish", "vessel/8", "echo", "--label", "echo", "--endpoint", service.to_str().expect("path")]).await;
    let through_b = Route { instance: c.instance.fingerprint.clone(), via: Some(b.instance.fingerprint.clone()) };
    eventually("A binds C's publication through B", || async {
        a.binding(&id).await.is_some_and(|binding| binding.state == BindingState::Available { route: through_b.clone() })
    })
    .await;
    assert!(round_trip(&binding_path(&a.runtime(), &id), b"through the hub").await);
    let back = a.endpoint("echo.sock");
    let _back = echo(&back);
    let reply = PublicationId::new("vessel/8", "reply");
    a.cli(&["publish", "vessel/8", "reply", "--label", "echo", "--endpoint", back.to_str().expect("path")]).await;
    eventually("C binds A's publication through B", || async { round_trip(&binding_path(&c.runtime(), &reply), b"back").await }).await;

    b.cli(&["trust", "remove", &c.instance.fingerprint.0]).await;
    eventually("A's route to C goes with C's link to B", || async {
        let diagnostics: Diagnostics = a.control.get(api::DIAGNOSTICS).await.expect("diagnostics");
        !diagnostics.routes.iter().any(|route| route.instance == c.instance.fingerprint)
    })
    .await;
}

// Three homes that all link to each other, and a new device that dials one of
// them over SSH and that every home comes to trust by key alone. Through the
// one home it dials, the device reaches all three. A home that has not heard
// of it yet refuses it, and lets it in as soon as it has. A home that removes
// it closes what it has open there, and the others go on.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_new_device_reaches_every_home_through_the_one_it_dials() {
    let sshd = ssh_fixture::Sshd::start().await;
    let alias = node::SshAlias::new(&sshd);
    let homes = [Node::start("").await, Node::start("").await, Node::start("").await];
    for (at, home) in homes.iter().enumerate() {
        for (_, other) in homes.iter().enumerate().filter(|(other, _)| *other != at) {
            home.trust(other).await;
        }
    }
    let mut doors = Vec::new();
    for home in &homes {
        let service = home.endpoint("echo.sock");
        let id = PublicationId { scope: Scope::instance(&home.instance.fingerprint), name: "door".into() };
        doors.push((echo(&service), id.clone()));
        home.cli(&["publish", &id.scope.0, "door", "--label", "echo", "--endpoint", service.to_str().expect("path")]).await;
    }

    let device = Node::start_with("", alias.env.clone()).await;
    let [dialed, second, third] = &homes;
    let remote = format!("env TENDER_ROOT={} {}", dialed.root.path().display(), env!("CARGO_BIN_EXE_tender"));
    device.cli(&["trust", "add", &dialed.instance.key.0, "--name", "dialed", "--ssh", "tender-peer", "--remote-tender", &remote]).await;
    for far in [second, third] {
        device.cli(&["trust", "add", &far.instance.key.0, "--name", "far"]).await;
    }
    let trusts_device = async |home: &Node| {
        home.cli(&["trust", "add", &device.instance.key.0, "--name", "device"]).await;
    };
    let reaches = async |at: usize, via: Option<&Node>| {
        let (home, id) = (&homes[at], &doors[at].1);
        let route = Route { instance: home.instance.fingerprint.clone(), via: via.map(|via| via.instance.fingerprint.clone()) };
        eventually("the device binds the home's door", || async {
            device.binding(id).await.is_some_and(|binding| binding.state == BindingState::Available { route: route.clone() })
        })
        .await;
        assert!(round_trip(&binding_path(&device.runtime(), id), b"at the door").await);
    };
    let refused_by = async |home: &Node| {
        eventually("the home refuses the device", || async {
            let diagnostics: Diagnostics = device.control.get(api::DIAGNOSTICS).await.expect("diagnostics");
            diagnostics.peers.iter().any(|peer| {
                peer.fingerprint == home.instance.fingerprint
                    && matches!(&peer.state, PeerState::Unreachable { reason } if reason.contains("Denied"))
            })
        })
        .await;
    };

    trusts_device(dialed).await;
    reaches(0, None).await;
    refused_by(second).await;
    refused_by(third).await;
    trusts_device(second).await;
    reaches(1, Some(dialed)).await;
    refused_by(third).await;
    trusts_device(third).await;
    reaches(2, Some(dialed)).await;

    let mut open = rigging_stream::local::connect(&binding_path(&device.runtime(), &doors[1].1)).await.expect("the second home's door");
    open.write_all(b"held").await.expect("write");
    let mut held = [0; 4];
    open.read_exact(&mut held).await.expect("the echo");
    second.cli(&["trust", "remove", &device.instance.fingerprint.0]).await;
    let ended = timeout(Duration::from_secs(10), open.read(&mut held)).await.expect("closed at once");
    assert!(matches!(ended, Ok(0) | Err(_)), "the removed device's connection stayed open: {ended:?}");
    reaches(2, Some(dialed)).await;
}

// Accepting a key already trusted with a route keeps the route, so pairing
// in the other direction does not stop this side following the peer.
#[tokio::test]
async fn accepting_a_member_keeps_its_route() {
    let near = Node::start("").await;
    let far = Node::start("").await;
    near.trust(&far).await;
    near.cli(&["trust", "accept", &far.instance.key.0, "--name", "far"]).await;
    let members: Vec<api::TrustedMember> = near.control.get(api::TRUSTED).await.expect("group");
    let route = members[0].instance.route.as_ref().and_then(|route| route.socket.as_deref());
    assert_eq!((members.len(), members[0].instance.name.as_str(), route), (1, "far", Some(far.instance.peer_socket.as_path())));
}

// Changing a member's route restarts its follower: a member trusted at a
// wrong socket is unreachable until its route is corrected.
#[tokio::test]
async fn corrected_route_restarts_following() {
    let host = Node::start("").await;
    let viewer = Node::start("").await;
    // With no route of the host's own, no link of the host's gives the viewer
    // a way there: only the viewer's configured route does.
    host.cli(&["trust", "add", &viewer.instance.key.0, "--name", "viewer"]).await;
    let wrong = viewer.endpoint("nowhere");
    viewer.cli(&["trust", "add", &host.instance.key.0, "--socket", wrong.to_str().expect("path")]).await;
    eventually("the wrong route is unreachable", || async {
        let diagnostics: Diagnostics = viewer.control.get(api::DIAGNOSTICS).await.expect("diagnostics");
        diagnostics.peers.iter().any(|peer| matches!(peer.state, PeerState::Unreachable { .. }))
    })
    .await;
    let service = host.endpoint("echo.sock");
    let _echo = echo(&service);
    host.cli(&["publish", "vessel/5", "echo", "--label", "echo", "--endpoint", service.to_str().expect("path")]).await;
    viewer.trust(&host).await;
    let id = PublicationId::new("vessel/5", "echo");
    eventually("the corrected route is followed", || async {
        viewer.binding(&id).await.is_some_and(|binding| matches!(binding.state, BindingState::Available { .. }))
    })
    .await;
    assert!(round_trip(&paths::binding_path(&viewer.runtime(), &id), b"rerouted").await);
}

// A withdrawn publication's Binding stays for its grace, then goes, on the
// publishing instance and on the one following it; publishing the identity
// again brings it back at the same path.
#[tokio::test]
async fn withdrawn_bindings_end_after_their_grace() {
    let a = Node::start("binding_grace_seconds = 1\n").await;
    let b = Node::start("binding_grace_seconds = 1\n").await;
    a.trust(&b).await;
    b.trust(&a).await;
    let service = a.endpoint("echo.sock");
    let _echo = echo(&service);
    let endpoint = service.to_str().expect("path");
    let id = PublicationId::new("vessel/4", "echo");
    a.cli(&["publish", "vessel/4", "echo", "--label", "echo", "--endpoint", endpoint]).await;
    let (path, own) = (binding_path(&b.runtime(), &id), binding_path(&a.runtime(), &id));
    eventually("B binds it", || async { round_trip(&path, b"before").await }).await;
    a.cli(&["withdraw", "vessel/4", "echo"]).await;
    eventually("withdrawal reaches B", || async {
        b.binding(&id)
            .await
            .is_some_and(|binding| matches!(binding.state, BindingState::Unavailable { reason: UnavailableReason::Withdrawn, .. }))
    })
    .await;
    assert!(refused_promptly(&path).await, "during its grace the Binding refuses");
    eventually("the grace ends the Bindings", || async {
        b.binding(&id).await.is_none() && a.binding(&id).await.is_none() && !present(&path) && !present(&own)
    })
    .await;
    a.cli(&["publish", "vessel/4", "echo", "--label", "echo", "--endpoint", endpoint]).await;
    eventually("publishing again binds it again at the same path", || async { round_trip(&path, b"after").await }).await;
}

// A `tender/<fingerprint>` scope is followed from that instance alone: a
// helper's instance scope published into A is bound neither on A nor on B,
// while A's own instance scope is.
#[tokio::test]
async fn instance_scopes_are_followed_from_their_instance_only() {
    let helper = Identity::generate();
    let helper_scope = Scope::instance(&helper.fingerprint()).0;
    let a = Node::start(&format!("[[grant]]\ngrantee = \"{}\"\nscope = \"{helper_scope}\"\n", helper.fingerprint().0)).await;
    let b = Node::start("").await;
    a.trust(&b).await;
    b.trust(&a).await;
    let client = SshTender::new(a.instance.peer_socket.clone(), a.instance.fingerprint.clone(), vec![helper.clone()]).expect("helper");
    let session = Session { caller: helper.fingerprint(), pinned_host: a.instance.fingerprint.clone(), via: None };
    let helpers = PublicationId::new(helper_scope, "terminal");
    let request = PublishRequest { id: helpers.clone(), label: Label("echo".into()), display: String::new(), audience: None };
    let _published = client.publish(&session, request).await.expect("the helper publishes its own instance scope");
    let service = a.endpoint("echo.sock");
    let _echo = echo(&service);
    let own_scope = Scope::instance(&a.instance.fingerprint).0;
    a.cli(&["publish", &own_scope, "terminal", "--label", "echo", "--endpoint", service.to_str().expect("path")]).await;
    let own = PublicationId::new(own_scope, "terminal");
    eventually("B binds A's own instance scope", || async { b.binding(&own).await.is_some() }).await;
    eventually("A binds its own", || async { a.binding(&own).await.is_some() }).await;
    assert!(a.binding(&helpers).await.is_none() && b.binding(&helpers).await.is_none(), "not from the instance it names");
    assert!(!present(&binding_path(&b.runtime(), &helpers)));
}

// A viewer that publishes an identity itself carries it on its own copy,
// even while another instance's copy is live.
#[tokio::test]
async fn own_copy_is_chosen_first() {
    let host = Node::start("").await;
    let viewer = Node::start("").await;
    host.trust(&viewer).await;
    viewer.trust(&host).await;
    let (remote, own) = (host.endpoint("remote.sock"), viewer.endpoint("local.sock"));
    let (_remote, _own) = (echo(&remote), echo(&own));
    let id = PublicationId::new("vessel/5", "http");
    host.cli(&["publish", "vessel/5", "http", "--label", "http", "--endpoint", remote.to_str().expect("path")]).await;
    let path = binding_path(&viewer.runtime(), &id);
    eventually("the viewer binds the host's copy", || async { round_trip(&path, b"remote").await }).await;
    viewer.cli(&["publish", "vessel/5", "http", "--label", "http", "--endpoint", own.to_str().expect("path")]).await;
    #[cfg(unix)]
    eventually("the viewer's own copy carries it", || async { fs::read_link(&path).ok() == Some(own.clone()) }).await;
    #[cfg(windows)]
    eventually("the viewer's own copy carries it", || async {
        viewer.binding(&id).await.is_some_and(|binding| {
            binding.state == BindingState::Available { route: Route { instance: viewer.instance.fingerprint.clone(), via: None } }
        })
    })
    .await;
}

// A relative --endpoint is the caller's: the CLI makes it absolute, so the
// own Binding's link reaches the socket rather than dangling. A pipe name is
// never relative.
#[cfg(unix)]
#[tokio::test]
async fn relative_endpoint_is_the_callers() {
    let node = Node::start("").await;
    let service = node.endpoint("echo.sock");
    let _echo = echo(&service);
    let published = Command::new(env!("CARGO_BIN_EXE_tender"))
        .args(["publish", "vessel/6", "echo", "--label", "echo", "--endpoint", "echo.sock"])
        .env("TENDER_ROOT", node.root.path())
        .current_dir(node.root.path())
        .output()
        .await
        .expect("CLI");
    assert!(published.status.success(), "{}", String::from_utf8_lossy(&published.stderr));
    let path = binding_path(&node.runtime(), &PublicationId::new("vessel/6", "echo"));
    eventually("the own Binding links to the socket", || async { fs::read_link(&path).ok() == Some(service.clone()) }).await;
    assert!(round_trip(&path, b"relative").await);
}

// `tender path` warns when the computed path cannot be a Unix socket path. A
// Windows prefix is never too long: its root is hashed.
#[cfg(unix)]
#[tokio::test]
async fn path_warns_when_too_long_for_a_socket() {
    let path = |root: String| async move {
        Command::new(env!("CARGO_BIN_EXE_tender")).args(["path", "vessel/1", "x"]).env("TENDER_ROOT", root).output().await.expect("CLI")
    };
    let short = path("/r".into()).await;
    assert!(short.status.success() && short.stderr.is_empty());
    let deep = path(format!("/{}", "d".repeat(80))).await;
    assert!(deep.status.success());
    assert!(String::from_utf8_lossy(&deep.stderr).contains("longer than a Unix socket path"));
}
