//! A pane's data worker and a connection that goes silent (`StreamWatch`): input with no echo
//! and an unanswered ping resume the stream; a quiet terminal that answers pings, and a hidden
//! idle pane, keep theirs.
use super::*;

/// A data server for one pane's worker. Each connection is reported by the first byte of its
/// opening message (1 HELLO, 2 RESUME), answered with a WELCOME, then sends nothing. With
/// `answers`, a connection is read on so tungstenite answers pings (a quiet terminal, as the
/// Rex server does); without, it is held unread (a stream the server stopped feeding).
async fn data_server(listener: TcpListener, opened: flume::Sender<u8>, answers: bool) {
    let mut held = Vec::new();
    loop {
        let mut ws = accept(&listener, wire::PROTOCOL).await;
        let message = ws.next().await.unwrap().unwrap().into_data();
        let _ = opened.send(message[0]);
        let mut welcome = vec![0; 32];
        welcome[0] = 0x81;
        welcome[1..17].copy_from_slice(&[7; 16]);
        welcome[24] = 1;
        ws.send(Message::Binary(welcome.into())).await.unwrap();
        if answers {
            tokio::spawn(async move { while let Some(Ok(_)) = ws.next().await {} });
        } else {
            held.push(ws);
        }
    }
}

/// Runs one pane worker against `data_server` until `until` has seen what it waits for,
/// answering its ticket requests. Returns the pane's model.
async fn pane_worker(
    alive: bool,
    watch: StreamWatch,
    before: impl FnOnce(&flume::Sender<DataCommand>),
    until: impl AsyncFnOnce(flume::Receiver<u8>, Arc<Mutex<Model>>),
) -> Arc<Mutex<Model>> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (opened, openings) = flume::unbounded();
    let server = tokio::spawn(data_server(listener, opened, alive));
    let (host, tickets) = flume::unbounded();
    let answer = tokio::spawn(async move {
        while let Ok(command) = tickets.recv_async().await {
            if let HostCommand::Ticket { reply, .. } = command {
                let _ = reply.send(Ok(TerminalTicket {
                    token: "AAAAAAAAAAAAAAAAAAAAAA".into(),
                    bundled: false,
                }));
            }
        }
    });
    let model = Arc::new(Mutex::new(Model::default()));
    let (wake, _woken) = flume::bounded(1);
    let (host_wake, _host_woken) = flume::bounded(1);
    let (commands, data_commands) = flume::unbounded();
    before(&commands);
    let pane = PaneShared {
        model: model.clone(),
        wake,
        host_wake: title_wake::HostWake::new(host_wake),
    };
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let worker = tokio::task::spawn_local(run_data(
                endpoint,
                SESSION.into(),
                "block".into(),
                host,
                data_commands,
                pane,
                watch,
            ));
            tokio::select! {
                _ = worker => panic!("the worker ended"),
                _ = until(openings, model.clone()) => {}
            }
        })
        .await;
    server.abort();
    answer.abort();
    drop(commands);
    model
}

const QUICK: StreamWatch = StreamWatch {
    pong: Duration::from_millis(300),
    echo: Duration::from_millis(300),
    quiet: Duration::from_secs(3600),
    check: Duration::from_millis(50),
};

async fn next_opening(openings: &flume::Receiver<u8>, within: Duration) -> Option<u8> {
    tokio::time::timeout(within, openings.recv_async())
        .await
        .ok()
        .map(Result::unwrap)
}

#[tokio::test]
async fn input_without_an_echo_resumes_the_stream() {
    // The freeze this guards: a pane's stream stops delivering while everything above it
    // reads Live. Typing into it is the first thing anyone does, and must bring it back.
    let model = pane_worker(
        false,
        QUICK,
        |_| {},
        async |openings, model| {
            assert_eq!(openings.recv_async().await.unwrap(), 1, "first a HELLO");
            model.lock().unwrap().input_events += 1;
            let next = next_opening(&openings, Duration::from_secs(5)).await;
            assert_eq!(next, Some(2), "a RESUME, which loses and repeats nothing");
        },
    )
    .await;
    assert_eq!(model.lock().unwrap().notes.echo_resyncs, 1);
}

#[tokio::test]
async fn a_hidden_pane_still_resumes_when_typed_into() {
    // Visibility is the field that can go stale; input proves someone is looking.
    pane_worker(
        false,
        QUICK,
        |commands| commands.send(DataCommand::Visible(false)).unwrap(),
        async |openings, model| {
            assert_eq!(openings.recv_async().await.unwrap(), 1);
            model.lock().unwrap().input_events += 1;
            assert_eq!(
                next_opening(&openings, Duration::from_secs(5)).await,
                Some(2)
            );
        },
    )
    .await;
}

#[tokio::test]
async fn a_visible_pane_whose_ping_goes_unanswered_resumes() {
    let watch = StreamWatch {
        quiet: Duration::from_millis(300),
        ..QUICK
    };
    let model = pane_worker(
        false,
        watch,
        |_| {},
        async |openings, _| {
            assert_eq!(openings.recv_async().await.unwrap(), 1);
            assert_eq!(
                next_opening(&openings, Duration::from_secs(5)).await,
                Some(2)
            );
        },
    )
    .await;
    assert_eq!(model.lock().unwrap().notes.quiet_resyncs, 1);
}

#[tokio::test]
async fn a_quiet_pane_whose_connection_answers_pings_keeps_its_stream() {
    // An idle terminal on screen sends nothing for hours. Its connection is asked if it is
    // alive and answers; it must not be resumed (which re-sends the whole screen) every 30 s.
    let watch = StreamWatch {
        quiet: Duration::from_millis(200),
        ..QUICK
    };
    let model = pane_worker(
        true,
        watch,
        |_| {},
        async |openings, _| {
            assert_eq!(openings.recv_async().await.unwrap(), 1);
            assert_eq!(
                next_opening(&openings, Duration::from_millis(1500)).await,
                None,
                "a live quiet connection must not be resumed"
            );
        },
    )
    .await;
    let notes = model.lock().unwrap().notes;
    assert_eq!((notes.echo_resyncs, notes.quiet_resyncs), (0, 0));
}

#[tokio::test]
async fn a_hidden_idle_pane_keeps_its_stream() {
    // No input and not on screen: silence is just an idle terminal.
    let watch = StreamWatch {
        quiet: Duration::from_millis(100),
        ..QUICK
    };
    let model = pane_worker(
        false,
        watch,
        |commands| commands.send(DataCommand::Visible(false)).unwrap(),
        async |openings, _| {
            assert_eq!(openings.recv_async().await.unwrap(), 1);
            assert_eq!(
                next_opening(&openings, Duration::from_millis(800)).await,
                None,
                "a hidden idle pane must not reconnect"
            );
        },
    )
    .await;
    let notes = model.lock().unwrap().notes;
    assert_eq!((notes.echo_resyncs, notes.quiet_resyncs), (0, 0));
}

#[tokio::test]
async fn a_host_that_never_answers_a_ticket_does_not_hold_the_pane_forever() {
    let (host, _tickets) = flume::unbounded();
    let wait = Duration::from_millis(100);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        open_data("http://127.0.0.1:1", SESSION, "block", &host, wait),
    )
    .await
    .expect("open_data gave up on its own");
    let error = format!("{:#}", result.err().expect("an error"));
    assert!(error.contains("data ticket"), "{error}");
}
