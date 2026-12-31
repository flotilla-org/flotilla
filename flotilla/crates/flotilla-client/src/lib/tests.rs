use super::*;

async fn hello_result(daemon: VersionRange) -> Result<Option<String>, String> {
    let (client, server) = flotilla_transport::message::message_session_pair();
    let server_task = tokio::spawn(async move {
        let Some(Message::Hello { protocol_version, oldest_version, .. }) = server.read().await.expect("read client hello") else {
            panic!("expected client Hello");
        };
        assert_eq!(VersionRange::from_hello(protocol_version, oldest_version), Interface::ClientSocket.range());
        server
            .write(Message::Hello {
                protocol_version: daemon.current,
                oldest_version: Some(daemon.oldest),
                node_id: NodeId::new("daemon"),
                display_name: flotilla_protocol::hello_display_name("daemon", "daemon-build"),
                session_id: uuid::Uuid::nil(),
                connection_role: Some(ConnectionRole::Client),
                surface: None,
                crew_claims: Default::default(),
            })
            .await
            .expect("write daemon hello");
    });
    let result = SocketDaemon::from_session_stateful(client).await.map(|daemon| daemon.build_id().map(str::to_owned));
    server_task.await.expect("join hello server");
    result
}

#[tokio::test]
async fn a_daemon_sharing_a_version_is_spoken_to_and_one_sharing_none_is_refused_naming_both_ranges() {
    let interface = Interface::ClientSocket;
    let ours = interface.range();
    let newer = VersionRange::new(ours.current, ours.current + 3);
    assert_eq!(hello_result(newer).await, Ok(Some("daemon-build".to_string())));

    let too_new = VersionRange::new(ours.current + 1, ours.current + 2);
    let refusal = hello_result(too_new).await.expect_err("no shared version");
    assert_eq!(
        refusal,
        format!(
            "{} interface version mismatch: this client (build {}) speaks {ours}, the daemon (build daemon-build) speaks \
             {too_new}; this client (build {}) is too old",
            interface.name(),
            build_id(),
            build_id()
        )
    );
}

// A daemon that does not know the query of the fleet's hosts is not asked for it: a request it cannot
// read would end the connection.
#[tokio::test]
async fn an_older_daemon_is_not_asked_for_the_fleets_hosts() {
    for version in [CLIENT_READS_FLEET_HOSTS - 1, CLIENT_READS_FLEET_HOSTS] {
        let (client, server) = flotilla_transport::message::message_session_pair();
        let asked = tokio::spawn(async move {
            server.read().await.expect("read client hello");
            server
                .write(Message::Hello {
                    protocol_version: version,
                    oldest_version: Some(CLIENT_READS_FLEET_HOSTS - 1),
                    node_id: NodeId::new("daemon"),
                    display_name: flotilla_protocol::hello_display_name("daemon", "daemon-build"),
                    session_id: uuid::Uuid::nil(),
                    connection_role: Some(ConnectionRole::Client),
                    surface: None,
                    crew_claims: Default::default(),
                })
                .await
                .expect("write daemon hello");
            let Some(Message::Request { id, request: Request::SubscribeQueries { queries } }) = server.read().await.expect("read request")
            else {
                panic!("expected a subscription");
            };
            server.write(Message::ok_response(id, Response::SubscribeQueries(vec![]))).await.expect("answer");
            queries.into_iter().map(|cursor| cursor.query).collect::<Vec<_>>()
        });
        let daemon = SocketDaemon::from_session_stateful(client).await.expect("agreed");
        let convoys = QueryId::Convoys { scope: None };
        let cursors = [QueryId::FleetHosts, convoys.clone()].map(|query| QueryCursor { query, since: None });
        daemon.subscribe_queries(uuid::Uuid::nil(), &cursors).await.expect("subscribe");
        let known = if version < CLIENT_READS_FLEET_HOSTS { vec![convoys] } else { vec![QueryId::FleetHosts, convoys] };
        assert_eq!(asked.await.expect("the daemon"), known, "client version {version}");
    }
}

#[test]
fn replay_cursors_preserve_host_and_query_streams() {
    let host = StreamKey::Host { environment_id: flotilla_protocol::EnvironmentId::new("env-1") };
    let query = StreamKey::Query { query: QueryId::Convoys { scope: None } };
    let seen = HashMap::from([(host.clone(), 4), (query.clone(), 9)]);
    let cursors = encode_replay_cursors(&seen);
    assert!(cursors.contains(&ReplayCursor { stream: host, seq: 4 }));
    assert!(cursors.contains(&ReplayCursor { stream: query, seq: 9 }));
}

#[test]
fn query_cursors_use_known_sequences() {
    let query = QueryId::Convoys { scope: None };
    let subscriptions = Arc::new(std::sync::RwLock::new(HashSet::from([query.clone()])));
    let sequences = Arc::new(std::sync::RwLock::new(HashMap::from([(StreamKey::Query { query: query.clone() }, 3)])));
    // #3244: selected recovery preserves the known cursor and does not invent
    // interest for a query this client has not subscribed to.
    assert_eq!(query_cursor(&subscriptions, &sequences, &query), Some(QueryCursor { query, since: Some(3) }));
    assert_eq!(query_cursor(&subscriptions, &sequences, &QueryId::Independents { scope: None }), None);
}

// #3244: the socket reader repairs only the gapped query and keeps sibling
// delta delivery alive. This peer stands in for the daemon message boundary.
#[tokio::test(start_paused = true)]
async fn socket_gap_recovery_requests_one_query_and_keeps_sibling_deltas() {
    use flotilla_protocol::result_set::{QueryChanges, ResultDelta, ResultSet, Rows};

    let (client, server) = flotilla_transport::message::message_session_pair();
    let daemon = SocketDaemon::from_session(client).expect("socket client");
    let mut events = daemon.subscribe();
    let convoy = QueryId::Convoys { scope: None };
    let sibling = QueryId::Checkouts { scope: None };
    let cursors = vec![QueryCursor { query: convoy.clone(), since: None }, QueryCursor { query: sibling, since: None }];
    let (ready_tx, ready_rx) = oneshot::channel();
    let (done_tx, done_rx) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let Some(Message::Request { id, request: Request::SubscribeQueries { queries } }) = server.read().await.expect("read setup") else {
            panic!("subscription setup");
        };
        assert_eq!(queries.len(), 2);
        let set = |seq, rows| DaemonEvent::ResultSet(Box::new(ResultSet { seq, rows, state: Default::default() }));
        server
            .write(Message::ok_response(
                id,
                Response::SubscribeQueries(vec![
                    set(3, Rows::Convoys { scope: None, rows: vec![] }),
                    set(5, Rows::Checkouts { scope: None, rows: vec![] }),
                ]),
            ))
            .await
            .expect("seed cursors");
        ready_rx.await.expect("subscription seeded");
        server
            .write(Message::Event {
                event: Box::new(DaemonEvent::ResultDelta(Box::new(ResultDelta {
                    seq: 9,
                    changes: QueryChanges::Convoys { scope: None, changed: vec![], removed: vec![] },
                    state: None,
                }))),
            })
            .await
            .expect("send gap");
        let Some(Message::Request { id, request: Request::RecoverQueries { queries } }) = server.read().await.expect("read recovery")
        else {
            panic!("targeted recovery request");
        };
        assert_eq!(queries, vec![QueryCursor { query: QueryId::Convoys { scope: None }, since: Some(3) }]);
        server
            .write(Message::ok_response(id, Response::RecoverQueries(vec![set(9, Rows::Convoys { scope: None, rows: vec![] })])))
            .await
            .expect("recover snapshot");
        server
            .write(Message::Event {
                event: Box::new(DaemonEvent::ResultDelta(Box::new(ResultDelta {
                    seq: 6,
                    changes: QueryChanges::Checkouts { scope: None, changed: vec![], removed: vec![] },
                    state: None,
                }))),
            })
            .await
            .expect("sibling delta");
        done_rx.await.expect("events consumed before peer disconnects");
    });
    daemon.subscribe_queries(uuid::Uuid::nil(), &cursors).await.expect("subscribe");
    ready_tx.send(()).expect("ready");
    let mut recovered = false;
    let mut sibling_delta = false;
    for _ in 0..2 {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("event timeout").expect("event");
        match event {
            DaemonEvent::ResultSet(set) => {
                assert_eq!(set.seq, 9);
                recovered = true;
            }
            DaemonEvent::ResultDelta(delta) => {
                assert_eq!(delta.seq, 6);
                sibling_delta = true;
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
    assert!(recovered && sibling_delta);
    done_tx.send(()).expect("done");
    peer.await.expect("peer");
}
