use super::{document_tests::fixture, *};
use serde_json::json;
use tokio::{net::TcpStream, time::timeout};

mod research;

const CHAT_DEFAULTS_TEST_CONFIG: &str = r#"# Keep the owner settings.
[models]
front = "fixture"
[toryo]
host = "fixture"
project_model = "worker"
distro = "Ubuntu"
user = "worker"
bridge = "/toryo-server"
socket = "/toryo.sock"
owner_key_file = "owner-key"
"#;

#[tokio::test]
async fn chat_defaults_survive_regenerated_config_and_apply_to_new_chats() -> Result<()> {
    use fuzukue_server_protocol::{ChatDefaults, PermissionMode};

    let home = tempfile::tempdir()?;
    let config_path = home.path().join("config.toml");
    std::fs::write(&config_path, CHAT_DEFAULTS_TEST_CONFIG)?;
    let generated_config = std::fs::read_to_string(&config_path)?;
    let server = Arc::new(fixture(home.path())?);
    let (client_stream, server_stream) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(server_stream);
    let serving = server.clone();
    let task = tokio::spawn(async move { serving.client(input, output).await });
    let mut io = BufReader::new(client_stream);
    request(&mut io, json!({"op":"get_chat_defaults"})).await?;
    assert_eq!(
        reply(&mut io).await?["settings"],
        json!(ChatDefaults::default())
    );

    request(&mut io, json!({"op":"create_thread", "title":"Existing"})).await?;
    let existing = reply(&mut io).await?;
    assert_eq!(existing["thread"]["permission_mode"], "accept_edits");

    request(
        &mut io,
        json!({"op":"set_chat_defaults", "default_permission_mode":"plan"}),
    )
    .await?;
    assert_eq!(
        reply(&mut io).await?["settings"]["default_permission_mode"],
        "plan"
    );
    request(
        &mut io,
        json!({"op":"set_chat_defaults", "max_active_jobs_per_thread":8, "toryo_slots_per_workspace":5}),
    )
    .await?;
    let updated = ChatDefaults {
        default_permission_mode: PermissionMode::Plan,
        max_active_jobs_per_thread: 8,
        toryo_slots_per_workspace: 5,
    };
    assert_eq!(reply(&mut io).await?["settings"], json!(updated));
    assert_eq!(server.settings.chat_defaults(), updated);
    assert_eq!(std::fs::read_to_string(&config_path)?, generated_config);
    // The Windows supervisor regenerates this file when it launches a release.
    let next_config = generated_config.replace("front = \"fixture\"", "front = \"next-release\"");
    std::fs::write(&config_path, &next_config)?;
    assert_eq!(
        Settings::load_with_routes(home.path(), None)?.chat_defaults(),
        updated
    );
    let preferences = home.path().join("chat-defaults.toml");
    let saved_defaults = std::fs::read_to_string(&preferences)?;

    request(
        &mut io,
        json!({"op":"set_chat_defaults", "max_active_jobs_per_thread":17}),
    )
    .await?;
    assert_eq!(reply(&mut io).await?["code"], "invalid_request");
    request(&mut io, json!({"op":"set_chat_defaults", "toryo_slots_per_workspace":9})).await?;
    assert_eq!(reply(&mut io).await?["code"], "invalid_request");
    assert_eq!(std::fs::read_to_string(&preferences)?, saved_defaults);
    assert_eq!(std::fs::read_to_string(&config_path)?, next_config);
    assert_eq!(server.settings.chat_defaults(), updated);

    request(&mut io, json!({"op":"create_thread", "title":"New"})).await?;
    let new = reply(&mut io).await?;
    assert_eq!(new["thread"]["permission_mode"], "plan");
    let id = new["thread"]["id"]
        .as_str()
        .context("missing new thread id")?;
    assert_eq!(
        server.store.get(id)?.unwrap().permission_mode,
        PermissionMode::Plan
    );
    request(
        &mut io,
        json!({"op":"set_permission_mode", "thread_id":id, "mode":"confirm"}),
    )
    .await?;
    assert_eq!(reply(&mut io).await?["type"], "accepted");
    assert_eq!(
        server.store.get(id)?.unwrap().permission_mode,
        PermissionMode::Confirm
    );

    let id = existing["thread"]["id"]
        .as_str()
        .context("missing existing thread id")?;
    assert_eq!(
        server.store.get(id)?.unwrap().permission_mode,
        PermissionMode::AcceptEdits
    );
    drop(io);
    task.await??;
    Ok(())
}

#[tokio::test]
async fn unlimited_chat_defaults_negotiate_persist_and_preserve_permissions() -> Result<()> {
    let home = tempfile::tempdir()?;
    let config = home.path().join("config.toml");
    let preferences = home.path().join("chat-defaults.toml");
    std::fs::write(&config, format!("max_active_jobs_per_thread = 16\n{CHAT_DEFAULTS_TEST_CONFIG}"))?;
    // Older saved settings did not contain workspace slots.
    std::fs::write(&preferences, "default_permission_mode = 'confirm'\n")?;
    let mut server = fixture(home.path())?;
    server.settings = Settings::load_with_routes(home.path(), None)?;
    let server = Arc::new(server);
    let (client_stream, server_stream) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(server_stream);
    let serving = server.clone();
    let task = tokio::spawn(async move { serving.client(input, output).await });
    let mut io = BufReader::new(client_stream);

    let ack = hello(&mut io, Hello::local(&[negotiation::UNLIMITED_JOB_CONCURRENCY])).await?;
    assert_eq!(ack["enabled_capabilities"], json!([negotiation::UNLIMITED_JOB_CONCURRENCY]));
    request(&mut io, json!({"op":"get_chat_defaults"})).await?;
    assert_eq!(reply(&mut io).await?["settings"], json!({
        "default_permission_mode":"confirm",
        "max_active_jobs_per_thread":16,
        "toryo_slots_per_workspace":3,
    }));
    let existing = server.store.create_with_permission("Existing", PermissionMode::Plan)?;

    request(&mut io, json!({"op":"set_chat_defaults", "max_active_jobs_per_thread":0})).await?;
    assert_eq!(reply(&mut io).await?["settings"], json!({
        "default_permission_mode":"confirm",
        "max_active_jobs_per_thread":0,
        "toryo_slots_per_workspace":3,
    }));
    timeout(Duration::from_secs(1), server.wake_jobs.notified()).await?;
    request(&mut io, json!({"op":"set_chat_defaults", "toryo_slots_per_workspace":0})).await?;
    let unlimited = reply(&mut io).await?["settings"].clone();
    assert_eq!(unlimited, json!({
        "default_permission_mode":"confirm",
        "max_active_jobs_per_thread":0,
        "toryo_slots_per_workspace":0,
    }));
    timeout(Duration::from_secs(1), server.wake_jobs.notified()).await?;
    let saved = std::fs::read_to_string(&preferences)?;
    for (key, excessive) in [("max_active_jobs_per_thread", 17), ("toryo_slots_per_workspace", 9)] {
        for number in [json!(excessive), json!(-1), json!(0.5), json!("0"), json!(u64::MAX)] {
            let mut update = json!({"op":"set_chat_defaults", "default_permission_mode":"allow_all"});
            update[key] = number;
            request(&mut io, update).await?;
            assert_eq!(reply(&mut io).await?["code"], "invalid_request");
        }
    }
    assert_eq!(std::fs::read_to_string(&preferences)?, saved);
    request(&mut io, json!({"op":"get_chat_defaults"})).await?;
    assert_eq!(reply(&mut io).await?["settings"], unlimited);
    assert_eq!(json!(Settings::load_with_routes(home.path(), None)?.chat_defaults()), unlimited);
    assert_eq!(server.store.get(&existing.id)?.unwrap().permission_mode, PermissionMode::Plan);
    request(&mut io, json!({"op":"create_thread", "title":"New"})).await?;
    assert_eq!(reply(&mut io).await?["thread"]["permission_mode"], "confirm");

    request(&mut io, json!({"op":"set_chat_defaults", "max_active_jobs_per_thread":4, "toryo_slots_per_workspace":8})).await?;
    let finite = reply(&mut io).await?["settings"].clone();
    assert_eq!(finite, json!({
        "default_permission_mode":"confirm",
        "max_active_jobs_per_thread":4,
        "toryo_slots_per_workspace":8,
    }));
    assert_eq!(json!(Settings::load_with_routes(home.path(), None)?.chat_defaults()), finite);
    drop(io);
    task.await??;
    Ok(())
}

#[test]
fn unlimited_chat_defaults_load_from_config_and_reject_invalid_saved_values() -> Result<()> {
    let home = tempfile::tempdir()?;
    let config = home.path().join("config.toml");
    let preferences = home.path().join("chat-defaults.toml");
    let valid = "max_active_jobs_per_thread = 0\ntoryo_slots_per_workspace = 0";
    std::fs::write(&config, format!("{valid}\n{CHAT_DEFAULTS_TEST_CONFIG}"))?;
    let settings = Settings::load_with_routes(home.path(), None)?.chat_defaults();
    assert_eq!(settings.max_active_jobs_per_thread, 0);
    assert_eq!(settings.toryo_slots_per_workspace, 0);
    for (field, value) in [("max_active_jobs_per_thread", "17"), ("toryo_slots_per_workspace", "9"),
        ("max_active_jobs_per_thread", "-1"), ("toryo_slots_per_workspace", "1.5")] {
        std::fs::write(&preferences, format!("{field} = {value}\n"))?;
        assert!(Settings::load_with_routes(home.path(), None).is_err());
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn unlimited_workspace_slots_sync_sends_zero_and_requires_the_toryo_ack() -> Result<()> {
    use std::{fs, os::unix::fs::PermissionsExt};

    let home = tempfile::tempdir()?;
    let bridge = home.path().join("bridge");
    let calls = home.path().join("calls");
    fs::write(&calls, "")?;
    fs::write(&bridge, r#"#!/bin/sh
printf '%s\n' '{"type":"authenticated"}'
IFS= read -r request || exit 1
printf '%s\n' "$request" >> "$2"
case "$request" in
    *'"include_directories":false'*) printf '%s\n' '{"type":"error","value":"InvalidRequest"}' ;;
    *) printf '%s\n' '{"type":"workspace_slots_set"}' ;;
esac
"#)?;
    fs::set_permissions(&bridge, fs::Permissions::from_mode(0o700))?;
    fs::write(home.path().join("owner-key"), "fixture-key")?;
    fs::write(home.path().join("config.toml"), format!(r#"
        [models]
        front = "fixture"
        [toryo]
        host = "fixture-toryo"
        project_workspace = "project"
        project_model = "fixture"
        owner_key_file = "owner-key"
        distro = "fixture"
        user = "fixture"
        bridge = {bridge:?}
        socket = {calls:?}
    "#))?;
    let mut server = fixture(home.path())?;
    server.settings = Settings::load_with_routes(home.path(), None)?;
    let server = Arc::new(server);
    let syncing = server.clone();
    let sync = tokio::spawn(async move { syncing.sync_workspace_slots().await });
    let expected = |slots, workspace, include_directories| json!({
        "op":"agent", "owner_key":"fixture-key", "call":{
            "op":"set_workspace_slots", "workspace":workspace,
            "include_directories":include_directories, "slots":slots,
        }
    });
    for (index, slots) in [3, 0, 2].into_iter().enumerate() {
        if index != 0 {
            let response = server.dispatch(Request::SetChatDefaults {
                default_permission_mode: None,
                max_active_jobs_per_thread: None,
                toryo_slots_per_workspace: Some(slots),
            })?;
            assert!(matches!(response, Response::ChatDefaults { settings } if settings.toryo_slots_per_workspace == slots));
        }
        let frame = timeout(Duration::from_secs(3), async {
            loop {
                let log = fs::read_to_string(&calls)?;
                if let Some(line) = log.split_terminator('\n').nth(index).filter(|_| log.ends_with('\n')) {
                    return Ok::<Value, anyhow::Error>(serde_json::from_str(line)?);
                }
                sleep(Duration::from_millis(10)).await;
            }
        }).await??;
        assert_eq!(frame, expected(slots, "project", true));
    }
    sync.abort();
    let route = server.settings.workspace(Some("fixture-toryo"))?;
    let rejection = route.set_workspace_slots(Some("directory"), false, 0).await.unwrap_err();
    assert!(rejection.to_string().contains("did not confirm unlimited slots"));
    assert!(rejection.downcast_ref::<crate::bridge::RemoteError>().is_some());
    let log = fs::read_to_string(&calls)?;
    let frames: Vec<Value> = log.lines().map(serde_json::from_str).collect::<serde_json::Result<_>>()?;
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[3], expected(0, "directory", false));
    Ok(())
}

#[test]
fn managed_tailnet_listener_excludes_non_tailnet_interfaces() {
    let address = managed_tailnet_address("100.94.101.24", 49964).unwrap();
    assert_eq!(address.to_string(), "100.94.101.24:49964");
    for invalid in ["0.0.0.0", "127.0.0.1", "192.168.0.1", "100.128.0.1", "::"] {
        assert!(managed_tailnet_address(invalid, 49964).is_err());
    }
}

#[tokio::test]
async fn native_serve_keeps_loopback_ready_and_authenticates_tailnet_peers() -> Result<()> {
    use fuzukue_server_protocol::enrollment::{tls, Reprovision};
    use tokio::{net::TcpSocket, sync::oneshot};

    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let (ready, mut readiness) = mpsc::channel(1);
    let publish_ready = |address| {
        ready.try_send(address)?;
        Ok(())
    };
    let native = NativeService {
        root: home.path(),
        publish_ready: &publish_ready,
        check_workers: &|| Ok(()),
    };

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let client_socket = || -> Result<TcpSocket> {
        let socket = TcpSocket::new_v4()?;
        socket.bind("127.0.0.1:0".parse()?)?;
        Ok(socket)
    };
    let authorized = client_socket()?;
    let unauthorized = client_socket()?;
    let (auth, settings, seed) = remote_enrollment::tests::listener_fixture(
        home.path(), address, authorized.local_addr()?, unauthorized.local_addr()?,
    );
    let (start_tailnet, start) = oneshot::channel();
    let (tailnet_ready, bound) = oneshot::channel();
    let serve = server.serve_with_tailnet(Some(&native), |clients| async move {
        start.await?;
        tailnet_ready.send(()).map_err(|_| anyhow::anyhow!("listener test ended"))?;
        forward_tailnet(listener, Arc::new(auth), clients).await
    });
    let exercise = async move {
        let local = readiness.recv().await.context("Native loopback never became ready")?;
        assert!(local.ip().is_loopback());
        assert_ne!(local, address);
        let mut loopback = BufReader::new(TcpStream::connect(local).await?);
        request(&mut loopback, json!({"op":"list_threads"})).await?;
        assert_eq!(reply(&mut loopback).await?["type"], "threads");

        start_tailnet.send(()).map_err(|_| anyhow::anyhow!("tailnet listener was not started"))?;
        bound.await?;
        let socket = authorized.connect(address).await?;
        let stream = tls::authenticate(socket, &settings, &seed).await?;
        let mut remote = BufReader::new(stream);
        assert_eq!(hello(&mut remote, Hello::local(&[])).await?["type"], "hello_ack");
        request(&mut remote, json!({"op":"list_threads"})).await?;
        assert_eq!(reply(&mut remote).await?["type"], "threads");

        let socket = unauthorized.connect(address).await?;
        let error = tls::authenticate(socket, &settings, &seed).await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<Reprovision>().map(|error| error.0),
            Some("The server denied this enrollment"),
        );
        request(&mut loopback, json!({"op":"list_threads"})).await?;
        assert_eq!(reply(&mut loopback).await?["type"], "threads");

        std::fs::write(native.root.join("native-force-stop"), b"")?;
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(8), async { tokio::try_join!(serve, exercise) }).await??;
    Ok(())
}

async fn connect(server: Arc<Server>) -> Result<BufReader<TcpStream>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (input, output) = stream.into_split();
        server.client(input, output).await.unwrap();
    });
    Ok(BufReader::new(TcpStream::connect(address).await?))
}

async fn request(io: &mut (impl AsyncWrite + Unpin), request: Value) -> Result<()> {
    let mut frame = serde_json::to_vec(&request)?;
    frame.push(b'\n');
    io.write_all(&frame).await?;
    Ok(())
}

async fn reply(io: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Result<Value> {
    let mut frame = String::new();
    timeout(Duration::from_secs(3), io.read_line(&mut frame)).await??;
    Ok(serde_json::from_str(&frame)?)
}

async fn hello(
    io: &mut (impl tokio::io::AsyncBufRead + AsyncWrite + Unpin),
    offer: Hello,
) -> Result<Value> {
    let request_frame = Request::Hello { offer };
    request(io, serde_json::to_value(request_frame)?).await?;
    reply(io).await
}

#[tokio::test]
async fn literature_review_todos_are_atomic_idempotent_and_thread_scoped() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = fixture(home.path())?;
    let target = server.store.create("Review target")?.id;
    let other = server.store.create("Other conversation")?.id;
    let (client, transport) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(transport);
    let mut client = BufReader::new(client);
    let exercise = async {
        let item = json!({"key": "a".repeat(64), "text": "Review lit:reader"});
        let request_frame = json!({
            "op": "add_literature_review_todos", "thread_id": target, "items": [item],
        });
        let mut invalid = request_frame.clone();
        invalid["items"].as_array_mut().unwrap().push(json!({"key": "invalid", "text": "Other"}));
        request(&mut client, invalid).await?;
        assert_eq!(reply(&mut client).await?["type"], "error");
        assert!(server.store.todo_list(&target, true)?.is_empty());

        let mut missing = request_frame.clone();
        missing["thread_id"] = json!("unknown");
        request(&mut client, missing).await?;
        assert_eq!(reply(&mut client).await?["type"], "error");

        for count in [1, 0] {
            request(&mut client, request_frame.clone()).await?;
            let result = reply(&mut client).await?;
            assert_eq!(result["type"], "literature_review_todos_added");
            assert_eq!(result["thread_id"], target);
            assert_eq!(result["created"], count);
        }
        let todos = server.store.todo_list(&target, true)?;
        assert_eq!(todos.len(), 1);
        assert_eq!(todos[0].text, "Review lit:reader");
        assert!(server.store.todo_list(&other, true)?.is_empty());
        assert!(server.store.active_turn(&target)?.is_none());
        assert!(server.store.get(&target)?.unwrap().events.is_empty());
        drop(client);
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(server.client(input, output), exercise)?;
    Ok(())
}

#[tokio::test]
async fn writing_queries_require_negotiation_before_document_resolution() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = fixture(home.path())?;
    let build = fuzukue_server_protocol::PdfRevision::from_build(b"pdf", b"sync");
    let (client, transport) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(transport);
    let mut client = BufReader::new(client);
    let exercise = async {
        let offer = Hello::local(&[]).with_writing();
        let ack = hello(&mut client, offer).await?;
        assert_eq!(ack["enabled_capabilities"], json!(Hello::local(&[]).with_writing().capabilities));
        for frame in [
            json!({"op":"locate_pdf","document":"pdf","pdf_revision":build,"page":0,"x":0.5,"y":0.25}),
            json!({"op":"locate_source_in_pdf","document":"pdf","pdf_revision":build,"file":"main.tex","line":3}),
            json!({"op":"search_citations","document":"root","query":"foo","limit":8}),
            json!({"op":"check_citations","document":"root"}),
            json!({"op":"list_citation_locations","document":"root","key":"a","offset":0}),
            json!({"op":"list_citation_literature","document":"root","key":"a","bib_file":"book.bib","offset":0}),
        ] {
            let query: Request = serde_json::from_value(frame.clone())?;
            let capability = query.writing_capability().unwrap();
            request(&mut client, frame).await?;
            let response = reply(&mut client).await?;
            if negotiation::WritingCapabilities::IMPLEMENTED.supports(capability) {
                assert_eq!(response["code"], "not_found");
            } else {
                assert_eq!(response["code"], "unsupported_capability");
                assert_eq!(response["message"], format!("{capability} is not implemented"));
            }
            // Exercise the gated branch separately. Only the server resolves IDs.
            let response = server.document_request(query).await;
            assert!(matches!(response, Response::Error { code, .. } if code == "not_found"));
        }
        drop(client);
        Ok(())
    };
    tokio::try_join!(server.client(input, output), exercise)?;
    Ok(())
}

#[tokio::test]
async fn protocol_handshake_accepts_previous_tcp_clients_and_rejects_incompatible_peers(
) -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);

    // The V1 peer sends its first operation without waiting for a greeting.
    let mut old = connect(Arc::clone(&server)).await?;
    request(&mut old, json!({"op":"list_threads"})).await?;
    assert_eq!(
        reply(&mut old).await?,
        json!({"type":"threads", "threads":[]})
    );

    let mut previous = connect(Arc::clone(&server)).await?;
    let offer = Hello {
        protocol_current: negotiation::LEGACY,
        protocol_min: negotiation::LEGACY,
        protocol_max: negotiation::LEGACY,
        ..Hello::local(&[negotiation::DURABLE_REPLAY])
    };
    let response = hello(&mut previous, offer).await?;
    assert_eq!(response["type"], "hello_ack");
    assert_eq!(response["version"], negotiation::LEGACY);
    assert_eq!(response["enabled_capabilities"], json!([]));
    request(&mut previous, json!({"op":"list_threads"})).await?;
    assert_eq!(reply(&mut previous).await?["type"], "threads");

    let mut incompatible = connect(server).await?;
    let response = hello(
        &mut incompatible,
        Hello {
            protocol_current: negotiation::CURRENT + 2,
            protocol_min: negotiation::LEGACY,
            protocol_max: negotiation::CURRENT + 2,
            ..Hello::local(&[])
        },
    )
    .await?;
    assert_eq!(response["type"], "error");
    assert_eq!(response["code"], negotiation::INCOMPATIBLE_VERSION);
    assert!(response["message"]
        .as_str()
        .unwrap()
        .contains("intermediate release"));
    Ok(())
}

#[tokio::test]
async fn desk_text_reaches_the_subscriber_before_turn_completion() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = fixture(home.path())?;
    let thread = server.store.create("Streaming reply")?.id;
    let (client, transport) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(transport);
    let mut client = BufReader::new(client);
    let exercise = async {
        let ack = hello(&mut client, Hello::local(&[negotiation::DESK_REPLY_PREVIEW])).await?;
        assert_eq!(ack["enabled_capabilities"], json!([negotiation::DESK_REPLY_PREVIEW]));
        request(&mut client, json!({
            "op":"post_message", "thread_id":thread, "client_request_id":"stream", "text":"Start",
        })).await?;
        assert_eq!(reply(&mut client).await?["type"], "accepted");
        request(&mut client, json!({"op":"subscribe", "thread_id":thread, "after":0})).await?;
        assert_eq!(reply(&mut client).await?["event"]["type"], "user_message");
        let turn = server.store.active_turn(&thread)?.context("Missing active turn")?;
        for (text, replace) in [("Hello", true), (" there", false)] {
            server.checkpoint(&turn, None, None, &[EventBody::ReplyPreview {
                text: text.into(),
                replace,
            }])?;
            let event = reply(&mut client).await?;
            assert_eq!(event["event"]["type"], "reply_preview");
            assert_eq!(event["event"]["text"], text);
            assert_eq!(event["event"]["replace"], replace);
            assert!(server.store.active_turn(&thread)?.is_some());
        }
        server.checkpoint(&turn, None, None, &[EventBody::TurnFinished {
            outcome: "completed".into(),
        }])?;
        assert_eq!(reply(&mut client).await?["event"]["type"], "turn_finished");
        drop(client);
        Ok(())
    };
    tokio::try_join!(server.client(input, output), exercise)?;
    Ok(())
}

#[tokio::test]
async fn chat_followup_delivery_and_stop_are_bound_to_the_original_turn() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let id = server.store.create("Follow-ups")?.id;
    server.store.admit(&id, "first", "Start")?;
    let first = server.store.active_turn(&id)?.unwrap();
    let (client, transport) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(transport);
    let serving = Arc::clone(&server);
    let task = tokio::spawn(async move { serving.client(input, output).await });
    let mut io = BufReader::new(client);
    let mut post = json!({"op":"post_message", "thread_id":id, "client_request_id":"next", "text":"Follow up"});
    request(&mut io, post.clone()).await?;
    assert_eq!(reply(&mut io).await?["code"], "busy");
    post["queue_if_busy"] = true.into();
    request(&mut io, post.clone()).await?;
    assert_eq!(reply(&mut io).await?, json!({
        "type":"message_queued", "thread_id":id, "client_request_id":"next"
    }));
    assert!(!server.store.cancel_requested(&first)?);
    let stop = json!({"op":"cancel", "thread_id":id, "expected_cursor":1});
    request(&mut io, stop.clone()).await?;
    assert_eq!(reply(&mut io).await?["type"], "accepted");
    assert!(server.store.cancel_requested(&first)?);
    server.checkpoint(&first, None, None, &[EventBody::TurnFinished { outcome: "cancelled".into() }])?;
    request(&mut io, stop).await?;
    assert_eq!(reply(&mut io).await?["code"], "conflict");
    let next = server.store.active_turn(&id)?.unwrap();
    assert_eq!(next.request_id, "next");
    assert!(!next.cancel);
    request(&mut io, post).await?;
    assert_eq!(reply(&mut io).await?["cursor"], next.cursor);
    request(&mut io, json!({"op":"subscribe", "thread_id":id, "after":2})).await?;
    assert_eq!(reply(&mut io).await?["event"]["type"], "turn_finished");
    assert_eq!(reply(&mut io).await?["event"]["client_request_id"], "next");
    drop(io);
    task.await??;
    Ok(())
}

#[tokio::test]
async fn protocol_replay_and_request_dedup_survive_reopening_the_server_database() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let thread = server.store.create("Replay")?.id;
    let post = json!({"op":"post_message", "thread_id":thread, "client_request_id":"message-1", "text":"Start"});
    let mut connection = connect(Arc::clone(&server)).await?;
    request(&mut connection, post.clone()).await?;
    let accepted = reply(&mut connection).await?;
    assert_eq!(accepted["type"], "accepted");
    assert_eq!(accepted["cursor"], 1);
    request(
        &mut connection,
        json!({"op":"subscribe", "thread_id":thread, "after":0}),
    )
    .await?;
    assert_eq!(reply(&mut connection).await?["event"]["cursor"], 1);
    drop(connection);

    let turn = server
        .store
        .active_turn(&thread)?
        .context("missing admitted turn")?;
    server.checkpoint(
        &turn,
        None,
        Some("prompt-fixture"),
        &[
            EventBody::Progress {
                text: "Working".into(),
                worker_report: None,
            },
            EventBody::Question {
                prompt_id: "prompt-fixture".into(),
                text: "Continue?".into(),
            },
        ],
    )?;
    drop(server);

    let server = Arc::new(fixture(home.path())?);
    let offer = Hello::local(&[negotiation::DURABLE_REPLAY]);
    let mut connection = connect(Arc::clone(&server)).await?;
    let Response::HelloAck { ack } =
        serde_json::from_value(hello(&mut connection, offer.clone()).await?)?
    else {
        panic!("missing hello acknowledgement");
    };
    assert!(offer.accepts(&ack));
    request(&mut connection, post.clone()).await?;
    assert_eq!(reply(&mut connection).await?, accepted);
    let mut conflict = post;
    conflict["text"] = json!("Different");
    request(&mut connection, conflict).await?;
    assert_eq!(reply(&mut connection).await?["code"], "conflict");
    request(
        &mut connection,
        json!({"op":"subscribe", "thread_id":thread, "after":1}),
    )
    .await?;
    assert_eq!(reply(&mut connection).await?["event"]["cursor"], 2);
    assert_eq!(reply(&mut connection).await?["event"]["cursor"], 3);
    drop(connection);

    // Simulate an expired part of the log. Keep the admitted request and current prompt.
    rusqlite::Connection::open(home.path().join("conversations.sqlite3"))?.execute(
        "DELETE FROM events WHERE thread_id = ?1 AND cursor = 2",
        [&thread],
    )?;
    let mut resumed = connect(Arc::clone(&server)).await?;
    hello(&mut resumed, offer).await?;
    request(
        &mut resumed,
        json!({"op":"subscribe", "thread_id":thread, "after":1}),
    )
    .await?;
    let snapshot = reply(&mut resumed).await?;
    assert_eq!(snapshot["type"], "cursor_expired");
    assert_eq!(snapshot["cursor"], 3);
    assert_eq!(snapshot["thread"]["pending"]["id"], "prompt-fixture");
    assert_eq!(snapshot["thread"]["events"].as_array().unwrap().len(), 2);

    let turn = server
        .store
        .active_turn(&thread)?
        .context("missing recovered turn")?;
    server.checkpoint(
        &turn,
        None,
        None,
        &[EventBody::TurnFinished {
            outcome: "completed".into(),
        }],
    )?;
    assert_eq!(reply(&mut resumed).await?["event"]["cursor"], 4);
    Ok(())
}

#[tokio::test]
async fn conversation_model_choices_and_selection() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut server = fixture(home.path())?;
    server.settings.models.consult = Some("consult-model".into());
    let first = server.store.create("first")?;
    let second = server.store.create("second")?;
    server.store.set_conversation(&first.id, &crate::store::Conversation {
        fast: false,
        id: "old-session".into(),
        runtime: crate::desk::Desk::runtime(server.settings.desk.adapter).into(),
        model_provider: None,
        model: Some("previous-default".into()),
        effort: None,
    })?;
    let server = Arc::new(server);
    let mut io = connect(Arc::clone(&server)).await?;
    let ack = hello(&mut io, Hello::local(&[negotiation::CONVERSATION_MODEL_CHOICES])).await?;
    assert!(ack["enabled_capabilities"].as_array().unwrap().iter().any(|v| v == negotiation::CONVERSATION_MODEL_CHOICES));
    request(&mut io, json!({"op":"get_conversation_model_choices","thread_id":first.id})).await?;
    assert_eq!(reply(&mut io).await?, json!({"type":"conversation_model_choices","models":["fixture","consult-model"],"model":null,"default":"fixture","current":"previous-default"}));
    request(&mut io, json!({"op":"set_conversation_model","thread_id":first.id,"model":"consult-model"})).await?;
    assert_eq!(reply(&mut io).await?["model"], "consult-model");
    request(&mut io, json!({"op":"get_conversation_model_choices","thread_id":first.id})).await?;
    let choices = reply(&mut io).await?;
    assert_eq!(choices["model"], "consult-model");
    assert!(choices.get("current").is_none());
    request(&mut io, json!({"op":"get_conversation_model_choices","thread_id":second.id})).await?;
    assert_eq!(reply(&mut io).await?["model"], Value::Null);
    request(&mut io, json!({"op":"get_conversation_model_choices","thread_id":"missing"})).await?;
    assert_eq!(reply(&mut io).await?["type"], "error");
    Ok(())
}

#[tokio::test]
async fn role_model_settings_inherit_and_persist_per_conversation() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let first = server.store.create("First")?.id;
    let second = server.store.create("Second")?.id;
    server.store.set_conversation_model(&first, Some("legacy-front"))?;
    server.store.admit(&first, "active", "This turn is already running")?;

    let mut io = connect(Arc::clone(&server)).await?;
    let ack = hello(&mut io, Hello::local(&[negotiation::ROLE_MODEL_SETTINGS])).await?;
    assert_eq!(ack["enabled_capabilities"], json!([negotiation::ROLE_MODEL_SETTINGS]));

    request(&mut io, json!({"op":"get_role_model_settings","thread_id":first})).await?;
    let settings = reply(&mut io).await?;
    assert_eq!(settings["defaults"].as_object().unwrap().len(), 5);
    assert_eq!(settings["overrides"]["front"]["model"], "legacy-front");
    assert_eq!(settings["overrides"].as_object().unwrap().len(), 1);
    let light = &settings["defaults"]["light"];

    request(&mut io, json!({"op":"set_role_model","role":"light","selection":light})).await?;
    assert_eq!(reply(&mut io).await?["defaults"]["light"], *light);
    request(&mut io, json!({"op":"set_role_model","thread_id":first,"role":"light","selection":light})).await?;
    assert_eq!(reply(&mut io).await?["overrides"]["light"], *light);
    let mut changed = server.default_role_model(ModelRole::Light)?;
    changed.effort = Some("high".into());
    server.store.set_role_model(None, ModelRole::Light, Some(&changed))?;
    assert_eq!(server.resolve_role_model(&second, ModelRole::Light)?, changed);
    assert_ne!(server.resolve_role_model(&first, ModelRole::Light)?, changed);

    let legacy_front = server.resolve_role_model(&first, ModelRole::Front)?;
    let changed_front = ConversationModelSelection {
        auto_fast: false,
        fast: false,
        automatic: false,
        backend: Some(fuzukue_server_protocol::ConversationBackend::Claude),
        model: "fixture-sonnet".into(),
        effort: Some("high".into()),
    };
    server.store.set_role_model(None, ModelRole::Front, Some(&changed_front))?;
    assert_eq!(server.resolve_role_model(&second, ModelRole::Front)?, changed_front);
    assert_eq!(server.resolve_role_model(&first, ModelRole::Front)?, legacy_front);
    request(&mut io, json!({"op":"get_role_model_settings","thread_id":first})).await?;
    let settings = reply(&mut io).await?;
    assert_eq!(settings["overrides"]["front"], json!(legacy_front));
    assert_eq!(settings["defaults"]["front"], json!(changed_front));

    request(&mut io, json!({"op":"set_role_model","thread_id":first,"role":"front","selection":null})).await?;
    let settings = reply(&mut io).await?;
    assert!(settings["overrides"].get("front").is_none());
    assert_eq!(server.resolve_role_model(&first, ModelRole::Front)?, changed_front);
    assert!(server.store.active_turn(&first)?.is_some());

    let reopened = fixture(home.path())?;
    assert_eq!(reopened.resolve_role_model(&second, ModelRole::Light)?, changed);
    assert_eq!(
        json!(reopened.resolve_role_model(&first, ModelRole::Light)?),
        *light
    );
    assert_eq!(reopened.resolve_role_model(&first, ModelRole::Front)?, changed_front);
    assert!(reopened.store.role_model(Some(&second), ModelRole::Light)?.is_none());
    Ok(())
}

#[tokio::test]
async fn conversation_model_choices_report_claude_image_limit() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut server = fixture(home.path())?;
    server.settings.desk.adapter = Some(toryo_core::AgentAdapter::Claude);
    let thread = server.store.create("Claude desk")?;
    let mut io = connect(Arc::new(server)).await?;
    hello(&mut io, Hello::local(&[negotiation::CONVERSATION_MODEL_CHOICES])).await?;
    request(&mut io, json!({"op":"get_conversation_model_choices","thread_id":thread.id})).await?;
    assert_eq!(reply(&mut io).await?["claude_image_limit"], fuzukue_server_protocol::CLAUDE_IMAGE_LIMIT);
    Ok(())
}

#[tokio::test]
async fn conversation_alerts_follow_live_completion_and_approvals_across_threads() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let first = server.store.create("approval")?;
    let second = server.store.create("completion")?;
    let mut io = connect(Arc::clone(&server)).await?;
    let ack = hello(&mut io, Hello::local(&[negotiation::CONVERSATION_ALERTS])).await?;
    assert!(ack["enabled_capabilities"].as_array().unwrap().iter().any(|cap| cap == negotiation::CONVERSATION_ALERTS));
    request(&mut io, json!({"op":"watch_conversation_alerts"})).await?;
    assert_eq!(reply(&mut io).await?["type"], "conversation_alerts_ready");

    server.store.admit(&first.id, "first", "wait for approval")?;
    let first_turn = server.store.active_turn(&first.id)?.unwrap();
    server.checkpoint(&first_turn, None, Some("approval-id"), &[EventBody::Approval {
        prompt_id: "approval-id".into(),
        text: "Approve fixture request".into(),
    }])?;
    assert_eq!(reply(&mut io).await?["type"], "conversation_alert");

    server.store.admit(&second.id, "second", "complete a separate conversation")?;
    let second_turn = server.store.active_turn(&second.id)?.unwrap();
    server.checkpoint(&second_turn, None, None, &[EventBody::TurnFinished { outcome: "completed".into() }])?;
    assert_eq!(reply(&mut io).await?["type"], "conversation_alert");

    server.checkpoint(&first_turn, None, None, &[EventBody::WorkerStatus {
        job_id: "job".into(), workspace: "workspace".into(), status: "completed".into(),
        title: None, model: None,
    }])?;
    assert_eq!(reply(&mut io).await?["type"], "conversation_alert");

    server.checkpoint(&first_turn, None, None, &[EventBody::WorkerStatus {
        job_id: "other".into(), workspace: "workspace".into(), status: "completed".into(),
        title: None, model: None,
    }])?;
    assert!(tokio::time::timeout(std::time::Duration::from_millis(100), reply(&mut io)).await.is_err());
    let before_progress = server.store.conversation_event_tail()?;
    server.checkpoint(&first_turn, None, None, &[
        EventBody::Progress { text: "Still waiting".into(), worker_report: None },
        EventBody::WorkerStatus {
            job_id: "job".into(), workspace: "workspace".into(), status: "running".into(),
            title: None, model: None,
        },
    ])?;
    assert!(!server.store.has_conversation_alert(before_progress, server.store.conversation_event_tail()?)?);
    Ok(())
}

#[tokio::test]
async fn title_updates_are_delivered_without_a_conversation_alert() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let thread = server.store.create("New chat")?;
    server.store.admit(&thread.id, "first", "First question")?;
    let turn = server.store.active_turn(&thread.id)?.unwrap();
    assert!(server.store.checkpoint_with_title_claim(&turn, None, None, &[
        EventBody::ReplyDelta { text: "First answer".into(), document_edit: None },
        EventBody::TurnFinished { outcome: "completed".into() },
    ], true)?);
    let mut io = connect(Arc::clone(&server)).await?;
    hello(&mut io, Hello::local(&[negotiation::CONVERSATION_ALERTS, negotiation::CHAT_TITLE_UPDATES])).await?;
    request(&mut io, json!({"op":"watch_conversation_alerts"})).await?;
    assert_eq!(reply(&mut io).await?["type"], "conversation_alerts_ready");
    assert_eq!(reply(&mut io).await?["titles"][thread.id.as_str()], "New chat");

    assert!(server.store.save_generated_title(&thread.id, "Generated title")?);
    server.announce_changes();
    let update = reply(&mut io).await?;
    assert_eq!(update["type"], "thread_titles");
    assert_eq!(update["titles"][thread.id.as_str()], "Generated title");
    Ok(())
}

#[tokio::test]
async fn client_update_push_catchup_and_signed_tls_download() -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use fuzukue_server_protocol::{
        enrollment::tls,
        signed_update::{hash, Artifact, Channel, Protocol, Release, Role, SignedChannel, LINUX_X64, ORDER, SCHEMA, WINDOWS_LAUNCHER, WINDOWS_X64},
        update::ClientIdentity,
    };
    use ring::signature::{Ed25519KeyPair, KeyPair as _};
    use std::fs;

    async fn connect(server: Arc<Server>) -> Result<BufReader<tokio::io::DuplexStream>> {
        let (client, stream) = tokio::io::duplex(4096);
        let (input, output) = tokio::io::split(stream);
        tokio::spawn(async move { server.client(input, output).await.unwrap() });
        Ok(BufReader::new(client))
    }

    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let feed = home.path().join("feed");
    let revision = "b".repeat(40);
    let root = feed.join("releases").join(&revision);
    let windows_bytes = vec![0x5a; 160 * 1024];
    let platform_bytes = |platform| if platform == WINDOWS_X64 { windows_bytes.as_slice() } else { b"linux".as_slice() };
    let mut release = Release {
        schema: SCHEMA,
        revision: revision.clone(),
        protocol: Protocol { current: negotiation::CURRENT, min: negotiation::LEGACY, max: negotiation::CURRENT },
        artifacts: Vec::new(),
        windows_launcher: None,
        windows_enrollment: Vec::new(),
    };
    for platform in [LINUX_X64, WINDOWS_X64] {
        for role in ORDER {
            for file in platform.files(role) {
                let bytes = platform_bytes(platform);
                let artifact = Artifact {
                    platform, role, file, size: bytes.len() as u64, sha256: hash(bytes),
                };
                let path = artifact.path(&root);
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(path, bytes)?;
                release.artifacts.push(artifact);
            }
        }
    }
    let launcher_bytes = b"Write-Output 'test launcher'\n";
    let launcher = Artifact {
        platform: WINDOWS_X64,
        role: Role::Server,
        file: WINDOWS_LAUNCHER.into(),
        size: launcher_bytes.len() as u64,
        sha256: hash(launcher_bytes),
    };
    fs::write(launcher.path(&root), launcher_bytes)?;
    release.windows_launcher = Some(launcher);
    let manifest = serde_json::to_vec(&release)?;
    fs::write(root.join("manifest.json"), &manifest)?;
    let key = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
    let public = home.path().join("trusted-public-key");
    fs::write(&public, key.public_key().as_ref())?;
    let pointer = feed.join("channels/dogfood/manifest.json");
    fs::create_dir_all(pointer.parent().unwrap())?;
    let payload = serde_json::to_vec(&Channel {
        schema: SCHEMA, name: "dogfood".into(), sequence: 8,
        revision: revision.clone(), manifest_sha256: hash(&manifest),
    })?;
    let envelope = SignedChannel {
        payload: STANDARD.encode(&payload), signature: STANDARD.encode(key.sign(&payload).as_ref()),
    };

    let identity = |platform, sequence| ClientIdentity {
        platform, sequence, revision: "a".repeat(40), build_id: "a".repeat(40),
    };
    let mut windows = connect(Arc::clone(&server)).await?;
    let mut linux = connect(Arc::clone(&server)).await?;
    for (socket, platform) in [(&mut windows, WINDOWS_X64), (&mut linux, LINUX_X64)] {
        let ack = hello(socket, Hello::local(&[negotiation::CLIENT_PUSH_UPDATE])).await?;
        assert_eq!(ack["version"], 3);
        request(socket, serde_json::to_value(Request::WatchClientUpdates { client: identity(platform, 7) })?).await?;
        assert_eq!(reply(socket).await?, json!({"type":"client_updates_ready","update":null}));
    }

    fs::write(&pointer, serde_json::to_vec(&envelope)?)?;
    let config = serde_json::from_value(json!({
        "feed": feed, "trusted_public_key": public, "channel": "dogfood"
    }))?;
    let watcher = {
        let server = Arc::clone(&server);
        tokio::spawn(async move { server.client_updates.watch_feed(config).await })
    };
    for (socket, platform) in [(&mut windows, WINDOWS_X64), (&mut linux, LINUX_X64)] {
        let response: Response = serde_json::from_value(reply(socket).await?)?;
        let Response::UpdateAvailable { update } = response else { panic!("Missing update push") };
        assert_eq!(update.platform, platform);
        assert_eq!(update.sequence, 8);
        assert_eq!(update.revision, revision);
        assert_eq!(update.sha256, hash(platform_bytes(platform)));
        assert!(update.location.ends_with(&platform.files(fuzukue_server_protocol::signed_update::Role::Client)[0]));
    }

    for (sequence, available) in [(7, true), (8, false)] {
        let mut offline = connect(Arc::clone(&server)).await?;
        hello(&mut offline, Hello::local(&[negotiation::CLIENT_PUSH_UPDATE])).await?;
        request(&mut offline, serde_json::to_value(Request::WatchClientUpdates { client: identity(WINDOWS_X64, sequence) })?).await?;
        let response = reply(&mut offline).await?;
        assert_eq!(response["type"], "client_updates_ready");
        assert_eq!(!response["update"].is_null(), available);
    }

    let mut v2 = connect(Arc::clone(&server)).await?;
    let ack = hello(&mut v2, Hello {
        protocol_current: 2, protocol_max: 2,
        ..Hello::local(&[negotiation::DURABLE_REPLAY])
    }).await?;
    assert_eq!(ack["version"], 2);
    assert_eq!(ack["enabled_capabilities"], json!([negotiation::DURABLE_REPLAY]));
    request(&mut v2, json!({"op":"list_threads"})).await?;
    assert_eq!(reply(&mut v2).await?["type"], "threads");

    let artifact_path = release.client_artifact(WINDOWS_X64).unwrap().path(&root);
    for truncated in [false, true] {
        let expected = if truncated {
            let prefix = &windows_bytes[..96 * 1024];
            fs::write(&artifact_path, prefix)?;
            prefix
        } else {
            windows_bytes.as_slice()
        };
        let enrollment = tempfile::tempdir()?;
        let (client_io, server_io) = tokio::io::duplex(4096);
        let (auth, settings, peer, seed) = remote_enrollment::tests::fixture(enrollment.path());
        let serve = async {
            let (stream, id) = auth.authenticate_peer(server_io, &peer, async { Ok(true) }).await?;
            let (input, output) = tokio::io::split(stream);
            server.client_with_shutdown(input, output, &RwLock::new(false), Access::Enrolled(&auth, id)).await
        };
        let fetch = async {
            let stream = tls::authenticate(client_io, &settings, &seed).await?;
            let mut download = BufReader::new(stream);
            hello(&mut download, Hello::local(&[negotiation::CLIENT_PUSH_UPDATE])).await?;
            request(&mut download, serde_json::to_value(Request::FetchClientUpdate { platform: WINDOWS_X64, sequence: 8 })?).await?;
            let Response::ClientUpdateMetadata { metadata } = serde_json::from_value(reply(&mut download).await?)? else {
                panic!("Missing signed metadata");
            };
            assert!(metadata.verify("dogfood", &[0; 32]).unwrap_err().to_string().contains("invalid channel signature"));
            let mut tampered = metadata.clone();
            tampered.release.push(' ');
            assert!(tampered.verify("dogfood", key.public_key().as_ref()).unwrap_err().to_string().contains("manifest SHA-256 mismatch"));
            let (_, release) = metadata.verify("dogfood", key.public_key().as_ref())?;
            let artifact = release.client_artifact(WINDOWS_X64).unwrap();
            let mut bytes = Vec::new();
            loop {
                match serde_json::from_value(reply(&mut download).await?)? {
                    Response::ClientUpdateChunk { data } => bytes.extend(STANDARD.decode(data)?),
                    Response::ClientUpdateComplete if !truncated => break,
                    Response::Error { code, message } if truncated => {
                        assert_eq!(code, "client_update_unavailable");
                        assert!(message.contains("client artifact"));
                        break;
                    }
                    response => panic!("Unexpected download response: {response:?}"),
                }
            }
            assert_eq!(bytes, expected);
            assert_eq!(download.read(&mut [0]).await?, 0, "Expected a clean TLS close");
            if !truncated {
                artifact.copy_verified(bytes.as_slice(), std::io::sink())?;
                bytes[0] ^= 1;
                assert!(artifact.copy_verified(bytes.as_slice(), std::io::sink()).unwrap_err().to_string().contains("SHA-256 mismatch"));
            }
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(8), async { tokio::try_join!(serve, fetch) }).await??;
    }
    watcher.abort();
    Ok(())
}

#[tokio::test]
async fn protocol_history_pages_preserve_legacy_snapshot_and_resume_after_live_append() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let id = server.store.create("Paged conversation")?.id;
    for number in 0..40 {
        server.store.admit(&id, &format!("old-{number}"), "An earlier question")?;
        let turn = server.store.active_turn(&id)?.unwrap();
        server.checkpoint(&turn, None, None, &[
            EventBody::ReplyDelta { text: "An earlier reply".into(), document_edit: None },
            EventBody::TurnFinished { outcome: "completed".into() },
        ])?;
    }
    let page_request = json!({"op":"get_thread_page", "thread_id":id});
    let mut legacy = connect(Arc::clone(&server)).await?;
    request(&mut legacy, page_request.clone()).await?;
    assert_eq!(reply(&mut legacy).await?["code"], "unsupported_capability");
    request(&mut legacy, json!({"op":"get_thread", "thread_id":id})).await?;
    assert_eq!(reply(&mut legacy).await?["thread"]["events"].as_array().unwrap().len(), 120);

    let offer = Hello::local(&[
        negotiation::DOCUMENT_EVENTS, negotiation::DURABLE_REPLAY, negotiation::THREAD_HISTORY_PAGES,
    ]);
    let mut client = connect(Arc::clone(&server)).await?;
    let Response::HelloAck { ack } = serde_json::from_value(hello(&mut client, offer.clone()).await?)? else {
        panic!("Missing HelloAck");
    };
    assert_eq!(ack.version, 3);
    assert!(ack.supports(negotiation::THREAD_HISTORY_PAGES));
    request(&mut client, page_request).await?;
    let Response::ThreadPage { page } = serde_json::from_value(reply(&mut client).await?)? else {
        panic!("Missing initial history page");
    };
    assert_eq!(page.older, Some(97));
    assert_eq!(page.thread.events.len(), 24);
    assert_eq!(page.thread.events.last().unwrap().cursor, 120);

    request(&mut client, serde_json::to_value(Request::OpenEditorTab {
        target: fuzukue_server_protocol::EditorTabTarget::Conversation { thread_id: id.clone() },
        client_request_id: "open".into(),
    })?).await?;
    let Response::EditorTabChanged { tab: Some(tab) } = serde_json::from_value(reply(&mut client).await?)? else {
        panic!("Missing editor tab");
    };
    server.store.admit(&id, "new", "Stream while opening")?;
    let turn = server.store.active_turn(&id)?.unwrap();
    server.checkpoint(&turn, None, None, &[
        EventBody::ReplyDelta { text: "First delta".into(), document_edit: None },
    ])?;
    let subscribe = |after| serde_json::to_value(Request::SubscribeEditorTabWithDocumentEvents {
        tab: tab.clone(), thread_id: id.clone(), after,
    });
    request(&mut client, subscribe(120)?).await?;
    assert_eq!(reply(&mut client).await?["event"]["cursor"], 121);
    assert_eq!(reply(&mut client).await?["event"]["cursor"], 122);
    drop(client);

    let mut older = connect(Arc::clone(&server)).await?;
    hello(&mut older, offer.clone()).await?;
    request(&mut older, json!({"op":"get_thread_page", "thread_id":id, "before":page.older})).await?;
    let Response::ThreadPage { page } = serde_json::from_value(reply(&mut older).await?)? else {
        panic!("Missing older page");
    };
    assert!(page.older.is_none());
    assert_eq!(page.thread.events.len(), 96);
    assert_eq!(page.thread.events.last().unwrap().cursor, 96);

    let mut resumed = connect(server.clone()).await?;
    hello(&mut resumed, offer).await?;
    request(&mut resumed, subscribe(122)?).await?;
    server.checkpoint(&turn, None, None, &[
        EventBody::ReplyDelta { text: " after reconnect".into(), document_edit: None },
        EventBody::TurnFinished { outcome: "completed".into() },
    ])?;
    assert_eq!(reply(&mut resumed).await?["event"]["cursor"], 123);
    assert_eq!(reply(&mut resumed).await?["event"]["cursor"], 124);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn running_work_protocol_requires_a_query_bound_owner_proof() -> Result<()> {
    use fuzukue_server_protocol::RunningWorkQuery;
    use ring::hmac;

    let home = tempfile::tempdir()?;
    let credential = home.path().join("fixture-key");
    std::fs::write(&credential, "fixture-status-owner-key")?;
    let mut server = fixture(home.path())?;
    server.settings = toml::from_str(&format!(
        "port = 0\n[models]\nfront = 'test'\n[[toryo]]\nhost = 'fixture'\nproject_model = 'test'\nowner_key_file = {:?}\n[toryo.connection]\nkind = 'this_pc'\nendpoint = {:?}\n",
        credential, home.path().join("absent.sock"),
    ))?;
    let server = Arc::new(server);
    let query = RunningWorkQuery::default();
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"fixture-status-owner-key");
    let mut first = connect(Arc::clone(&server)).await?;
    request(&mut first, json!({"op":"running_work_challenge"})).await?;
    let nonce: [u8; 32] = serde_json::from_value(reply(&mut first).await?["nonce"].clone())?;
    let sig = hmac::sign(&key, &query.proof_message(&nonce));
    request(&mut first, json!({
        "op":"running_work_status","proof":sig.as_ref(),"query":{"job_id":"other","language":"en"},
    })).await?;
    assert_eq!(reply(&mut first).await?["code"], "unauthorized");

    let mut second = connect(Arc::clone(&server)).await?;
    request(&mut second, json!({"op":"running_work_challenge"})).await?;
    let nonce: [u8; 32] = serde_json::from_value(reply(&mut second).await?["nonce"].clone())?;
    let sig = hmac::sign(&key, &query.proof_message(&nonce));
    request(&mut second, json!({"op":"running_work_status","proof":sig.as_ref(),"query":query})).await?;
    let response = reply(&mut second).await?;
    assert_eq!(response["type"], "running_work_status", "{response}");
    assert_eq!(response["report"]["unavailable"][0]["host"], "fixture");
    assert_eq!(response["report"]["language"], "en");

    let mut replay = connect(server).await?;
    request(&mut replay, json!({"op":"running_work_status","proof":sig.as_ref(),"query":query})).await?;
    assert_eq!(reply(&mut replay).await?["code"], "unauthorized");
    Ok(())
}

#[tokio::test]
async fn running_work_language_is_loaded_from_disk_and_can_be_overridden() -> Result<()> {
    use fuzukue_server_protocol::RunningWorkQuery;

    let home = tempfile::tempdir()?;
    std::fs::write(home.path().join("config.toml"), format!(r#"
running_work_language = "ja"
default_workspace = "fixture"
[models]
front = "fixture"
[toryo]
host = "fixture"
project_model = "fixture"
owner_key_file = "missing-fixture-key"
[toryo.connection]
kind = "this_pc"
endpoint = {:?}
"#, home.path().join("absent.sock")))?;
    let mut server = fixture(home.path())?;
    server.settings = Settings::load_with_routes(home.path(), None)?;
    assert_eq!(server.running_work_status(None, RunningWorkQuery::default()).await?.language, "ja");
    assert_eq!(server.running_work_status(None, RunningWorkQuery {
        language: Some("en".into()),
        ..RunningWorkQuery::default()
    }).await?.language, "en");
    Ok(())
}

#[tokio::test]
async fn followups_and_live_activity_require_negotiation_and_skip_history() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let id = server.store.create("Queue")?.id;
    server.store.admit(&id, "test", "start")?;
    let turn = server.store.active_turn(&id)?.unwrap();
    let queue = json!({
        "op":"change_followup","thread_id":id,"turn_cursor":1,"id":"test-2",
        "change":{"action":"queue","text":"correction"}
    });
    let watch = json!({"op":"watch_open_work","thread_id":id});
    let mut old = connect(server.clone()).await?;
    request(&mut old, queue.clone()).await?;
    assert_eq!(reply(&mut old).await?["code"], "unsupported_capability");
    let mut client = connect(server.clone()).await?;
    hello(&mut client, Hello::local(&[negotiation::CHAT_FOLLOWUPS])).await?;
    let mut subscriber = connect(server.clone()).await?;
    hello(&mut subscriber, Hello::local(&[negotiation::CHAT_FOLLOWUPS, negotiation::DESK_ACTIVITY])).await?;
    request(&mut subscriber, watch.clone()).await?;
    assert_eq!(reply(&mut subscriber).await?["work"]["desk"]["followups"], json!([]));
    request(&mut client, queue).await?;
    assert_eq!(reply(&mut client).await?["type"], "accepted");
    assert_eq!(reply(&mut subscriber).await?["work"]["desk"]["followups"][0]["text"], "correction");
    let mut tracking = crate::desk::activity::Tracking::new(&server, &turn);
    let command = json!({"item":{"type":"commandExecution","id":"1","command":"cargo test"}});
    tracking.observe("item/started", &command);
    assert_eq!(reply(&mut subscriber).await?["work"]["desk"]["activity"]["kind"], "tests");
    request(&mut old, watch).await?;
    let legacy = reply(&mut old).await?;
    assert!(legacy["work"]["desk"].get("activity").is_none());
    assert!(legacy["work"]["desk"].get("followups").is_none());
    tracking.observe("item/started", &json!({"item":{"type":"webSearch","id":"2"}}));
    assert_eq!(reply(&mut subscriber).await?["work"]["desk"]["activity"]["kind"], "search");
    tracking.observe("item/completed", &json!({"item":{"id":"2"}}));
    assert_eq!(reply(&mut subscriber).await?["work"]["desk"]["activity"]["kind"], "tests");
    drop(tracking);
    assert!(reply(&mut subscriber).await?["work"]["desk"].get("activity").is_none());
    assert_eq!(server.store.events_after(&id, 0)?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn dependency_states_require_job_orchestration_negotiation() -> Result<()> {
    let home = tempfile::tempdir()?;
    let server = Arc::new(fixture(home.path())?);
    let thread = server.store.create("Queue")?.id;
    server.store.admit(&thread, "test", "start")?;
    let (parent, _) = server.store.delegate(&thread, "ws", &json!({"instruction":"First"}), 1)?;
    server.store.delegate(&thread, "ws", &json!({"instruction":"Second","after":[parent]}), 1)?;
    for (enabled, expected) in [(false, "queued"), (true, "waiting_dependency")] {
        let mut client = connect(server.clone()).await?;
        if enabled {
            hello(&mut client, Hello::local(&[negotiation::JOB_ORCHESTRATION])).await?;
        }
        request(&mut client, json!({"op":"watch_open_work","thread_id":thread})).await?;
        let work = reply(&mut client).await?;
        assert_eq!(work["work"]["jobs"][0]["state"], "queued");
        assert_eq!(work["work"]["jobs"][1]["state"], expected);
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn selection_context_real_wire_host_admission_replay_and_regeneration() -> Result<()> {
    use crate::bridge::TEST_SELECTION_HOST;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use fuzukue_server_protocol::source_reference::*;

    let home = tempfile::tempdir()?;
    let (connection, peer) = tokio::io::duplex(4096);
    let key = home.path().join("fixture-key");
    std::fs::write(&key, "synthetic")?;
    let mut server = fixture(home.path())?;
    server.settings = serde_json::from_value(json!({
        "models":{"front":"desk"},
        "toryo":[{"host":"desk","project_workspace":"project","project_model":"fixture",
            "owner_key_file":key,"connection":{"kind":"this_pc","endpoint":"unused"}}]
    }))?;
    let locator = DocumentLocator {
        toryo_id: "desk".into(),
        root_id: "project".into(),
        relative_path: "a.txt".into(),
    };
    let DocumentOutcome::Accepted(document) = server.store.register_document(&locator, "a.txt", None)? else {
        anyhow::bail!("registration")
    };
    let id = server.store.create("Sample")?.id;
    let bytes = b"not selected | mist";
    let target = SourceReference::new(
        project_scope(&locator),
        document.id,
        SourceKind::Text,
        SourceRevision::from_bytes(bytes),
        SourceLocator::Utf8Span { start: 15, end: 19 },
        None,
    )
    .unwrap();
    let frame = json!({"op":"post_selection","client_request_id":"ask","thread_id":id,
        "text":"this?","selection":target});
    let (client, transport) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(transport);
    let mut client = BufReader::new(client);
    let old = async {
        request(&mut client, frame.clone()).await?;
        assert_eq!(reply(&mut client).await?["code"], "unsupported_capability");
        drop(client);
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(server.client(input, output), old)?;
    let host = async {
        let mut stream = BufReader::new(peer);
        let offer = Hello::local(&[negotiation::SELECTION_STREAM]);
        request(&mut stream, json!({"type":"authenticated","hello":offer})).await?;
        let hello = reply(&mut stream).await?;
        let peer = serde_json::from_value(hello["offer"].clone())?;
        request(
            &mut stream,
            json!({"type":"hello_ack","value":offer.negotiate(&peer).unwrap()}),
        )
        .await?;
        let req = reply(&mut stream).await?;
        let call = &req["call"];
        assert_eq!(call["op"], "read_selection_stream");
        assert_eq!(call["relative_path"], "a.txt");
        assert_eq!(call["workspace"], "project");
        request(
            &mut stream,
            json!({"type":"file_chunk","value":{
                "revision":target.revision(),"offset":0,"size":bytes.len(),"data":STANDARD.encode(bytes),
                "media_type":"application/octet-stream"
            }}),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    let (client, transport) = tokio::io::duplex(4096);
    let (input, output) = tokio::io::split(transport);
    let mut client = BufReader::new(client);
    let exercise = async {
        hello(&mut client, Hello::local(&[negotiation::SELECTION_CONTEXT])).await?;
        let mut invalid = frame.clone();
        invalid["selection"]["scope"] = json!("wrong");
        request(&mut client, invalid).await?;
        assert_eq!(reply(&mut client).await?["code"], "selection_invalid");
        for _ in 0..2 {
            request(&mut client, frame.clone()).await?;
            assert_eq!(reply(&mut client).await?["type"], "accepted");
        }
        let mut conflict = frame.clone();
        conflict["selection"]["locator"]["start"] = json!(16);
        request(&mut client, conflict).await?;
        assert_eq!(reply(&mut client).await?["code"], "conflict");
        drop(client);
        Ok::<_, anyhow::Error>(())
    };
    let serve = TEST_SELECTION_HOST.scope(Some(connection).into(), server.client(input, output));
    tokio::try_join!(serve, host, exercise)?;
    let turn = server.store.active_turn(&id)?.unwrap();
    assert_eq!(turn.text, "this?");
    assert_eq!(server.store.admit(&id, "ask", "this?")?, Admission::Conflict);
    let frozen = server.store.turn_selection(&turn)?.unwrap();
    assert_eq!(frozen.data, json!({"text":"mist"}));
    let history = serde_json::to_value(server.store.get(&id)?.unwrap())?;
    assert_eq!(history["events"][0]["selection"], json!(target));
    assert!(!history.to_string().contains("mist"));
    server.store.checkpoint(
        &turn,
        None,
        None,
        &[
            EventBody::ReplyDelta {
                text: "sample".into(),
                document_edit: None,
            },
            EventBody::TurnFinished {
                outcome: "completed".into(),
            },
        ],
    )?;
    assert!(matches!(
        server.store.regenerate_reply(&id, 3)?,
        Action::Accepted(_)
    ));
    let retry = server.store.active_turn(&id)?.unwrap();
    assert_eq!(server.store.turn_selection(&retry)?.unwrap().reference, target);
    assert_eq!(
        server.store.admit_message(&id, "next", "more", &[], true)?,
        Admission::Queued
    );
    server.store.checkpoint(
        &retry,
        None,
        None,
        &[EventBody::TurnFinished {
            outcome: "completed".into(),
        }],
    )?;
    let next = server.store.active_turn(&id)?.unwrap();
    assert_eq!(next.text, "more");
    assert!(server.store.turn_selection(&next)?.is_none());
    Ok(())
}
