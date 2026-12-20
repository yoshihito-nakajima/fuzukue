//! Owner and agent requests over a WSL stdio bridge or a native Windows pipe.

use crate::settings::Toryo;
use anyhow::{ensure, Context, Result};
use fuzukue_server_protocol::negotiation::{
    Hello, HelloAck, SELECTION_STREAM, CITATION_LITERATURE, CITATION_LOCATIONS, CONFLICT_RESOLUTION, DURABLE_REPLAY, FILE_STREAM, INCOMPATIBLE_VERSION,
    DIRECTORY_JOB, DIRECTORY_MODE, JOB_ORCHESTRATION, INTEGRATION_QUEUE, INTEGRATION_PREFLIGHT, INTEGRATION_RETRY, UPDATE_REQUIRED, SYNCTEX_NAVIGATION, CITATIONS,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fmt, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

const MAX_REQUEST: u64 = fuzukue_server_protocol::DOCUMENT_FRAME_BYTES as u64;
// Native event frames can be 4 MiB before the envelope and JSON escaping.
// Match Toryo's status reader. A smaller bound would replay the same cursor
// forever when a command with 1 MiB of output precedes a cancellation.
const MAX_REPLY: u64 = 8 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(45);

#[derive(Debug)]
pub(crate) struct MissingCapability(pub &'static str);

impl fmt::Display for MissingCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "This Toryo does not support {}", self.0)
    }
}

impl std::error::Error for MissingCapability {}

#[derive(Deserialize)]
pub struct Reply {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    hello: Option<Hello>,
}

impl Reply {
    pub fn expect(self, kind: &str) -> Result<Value> {
        ensure!(
            self.kind == kind,
            "Expected Toryo {kind}, got {}",
            self.kind
        );
        Ok(self.value)
    }
}

#[derive(Debug)]
pub struct RemoteError(pub Value);

impl RemoteError {
    pub fn kind(&self) -> &str {
        self.0
            .as_str()
            .or_else(|| self.0.as_object()?.keys().next().map(String::as_str))
            .unwrap_or("Unknown")
    }
}

impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(reason) = self.0["AgentSettings"].as_str() {
            return write!(f, "Toryo rejected the Codex settings: {reason}");
        }
        let input = &self.0["InputRefused"];
        if let (Some(path), Some(kind)) = (input["path"].as_str(), input["kind"].as_str()) {
            return write!(f, "Toryo could not stage workspace input {path:?} ({kind}) safely");
        }
        if let Some(reason) = self.0["SandboxUnavailableWithReason"].as_str() {
            return write!(f, "Toryo command isolation unavailable: {reason}");
        }
        write!(f, "Toryo rejected the request ({})", self.kind())
    }
}

impl std::error::Error for RemoteError {}

pub struct Session {
    _child: Option<Child>,
    input: Box<dyn AsyncWrite + Unpin + Send>,
    durable_replay: bool,
    output: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
}

impl Session {
    async fn start(
        reader: impl AsyncRead + Unpin + Send + 'static,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
        child: Option<Child>,
        frame: &[u8],
        required_capabilities: &[&'static str],
    ) -> Result<Self> {
        let mut output = BufReader::new(Box::new(reader) as Box<dyn AsyncRead + Unpin + Send>);
        let greeting = read(&mut output, MAX_REQUEST).await?;
        ensure!(
            greeting.kind == "authenticated",
            "Expected Toryo authentication greeting"
        );
        let mut durable_replay = false;
        let mut missing = required_capabilities.first().copied();
        if let Some(peer) = greeting.hello {
            let offer = Hello::local(&[
                DURABLE_REPLAY, JOB_ORCHESTRATION, INTEGRATION_QUEUE, INTEGRATION_PREFLIGHT, INTEGRATION_RETRY, CONFLICT_RESOLUTION,
                fuzukue_server_protocol::negotiation::AGENT_START_DEADLINE,
                fuzukue_server_protocol::negotiation::AGENT_DEADLINE_EXTENSION,
                toryo_core::local::TIMED_DIRECTORY_DEVELOPMENT,
                FILE_STREAM, SELECTION_STREAM, DIRECTORY_MODE, DIRECTORY_JOB, fuzukue_server_protocol::negotiation::PDF_BATCH,
            ]).with_writing();
            let hello = toryo_core::local::Request::Hello {
                offer: offer.clone(),
            };
            let mut hello = serde_json::to_vec(&hello)?;
            hello.push(b'\n');
            writer.write_all(&hello).await?;
            writer.flush().await?;
            let response = read(&mut output, MAX_REQUEST).await?;
            ensure!(
                response.kind != INCOMPATIBLE_VERSION,
                "{INCOMPATIBLE_VERSION}: {UPDATE_REQUIRED}"
            );
            let ack: HelloAck = serde_json::from_value(response.expect("hello_ack")?)?;
            ensure!(
                ack.offer == peer && offer.accepts(&ack),
                "Invalid Toryo handshake"
            );
            durable_replay = ack.supports(DURABLE_REPLAY);
            missing = required_capabilities.iter().copied().find(|capability| !ack.supports(capability));
        }
        if let Some(capability) = missing {
            return Err(MissingCapability(capability).into());
        }
        writer.write_all(frame).await?;
        writer.flush().await?;
        // Input EOF detaches the caller, including while following job events.
        Ok(Self {
            _child: child,
            input: Box::new(writer),
            durable_replay,
            output,
        })
    }

    pub async fn next(&mut self) -> Result<Reply> {
        read(&mut self.output, MAX_REPLY).await
    }

    pub(super) async fn next_file_chunk(&mut self) -> Result<fuzukue_server_protocol::FileChunk> {
        let reply = timeout(DEADLINE, self.next()).await??;
        Ok(serde_json::from_value(reply.expect("file_chunk")?)?)
    }

    pub(super) async fn next_revision(&mut self) -> Result<String> {
        let reply = timeout(DEADLINE, self.next()).await??;
        Ok(serde_json::from_value(reply.expect("file_revision")?)?)
    }

    // Never wait for another frame or consume a partial line, control message,
    // or error. The normal reader owns those and enforces the frame limit.
    pub(crate) fn take_buffered_progress(&mut self, accept: impl FnOnce(&Value) -> bool) -> Option<Value> {
        let bytes = self.output.buffer();
        let len = bytes.iter().position(|&byte| byte == b'\n')? + 1;
        if len as u64 > MAX_REPLY {
            return None;
        }
        let reply: Reply = serde_json::from_slice(&bytes[..len]).ok()?;
        if reply.kind != "agent_progress" || !accept(&reply.value) {
            return None;
        }
        self.output.consume(len);
        Some(reply.value)
    }

    #[cfg(test)]
    pub(crate) fn from_frames(frames: Vec<u8>) -> Self {
        Self {
            _child: None,
            input: Box::new(tokio::io::sink()),
            durable_replay: true,
            output: BufReader::new(Box::new(std::io::Cursor::new(frames))),
        }
    }

    pub async fn acknowledge(&mut self, cursor: u64) -> Result<()> {
        if self.durable_replay {
            let frame = format!("{{\"op\":\"ack\",\"cursor\":{cursor}}}\n");
            let result = timeout(DEADLINE, async {
                self.input.write_all(frame.as_bytes()).await?;
                self.input.flush().await
            })
            .await?;
            // The peer may close after sending the final frames, before we
            // acknowledge one of them. The cursor is already saved locally;
            // keep reading so the end frame (or a real read error) decides
            // whether the stream completed successfully.
            if let Err(error) = result {
                if error.kind() != std::io::ErrorKind::BrokenPipe {
                    return Err(error.into());
                }
                self.durable_replay = false;
            }
        }
        Ok(())
    }
}

async fn read(output: &mut BufReader<impl AsyncRead + Unpin>, limit: u64) -> Result<Reply> {
    let mut frame = Vec::new();
    output.take(limit).read_until(b'\n', &mut frame).await?;
    ensure!(frame.len() < limit as usize || frame.ends_with(b"\n"),
        "Toryo response exceeds the {} MiB frame limit", limit / (1024 * 1024));
    if !frame.ends_with(b"\n") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "Toryo bridge closed without a complete response",
        ).into());
    }
    let reply = serde_json::from_slice::<Reply>(&frame)?;
    if reply.kind == "error" {
        return Err(RemoteError(reply.value).into());
    }
    Ok(reply)
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_SELECTION_HOST: std::cell::RefCell<Option<tokio::io::DuplexStream>>;
}

impl Toryo {
    pub async fn command(&self, command: Value, reply: &str) -> Result<Value> {
        self.call("command", command, reply).await
    }

    pub(crate) async fn set_workspace_slots(
        &self,
        workspace: Option<&str>,
        include_directories: bool,
        slots: u32,
    ) -> Result<()> {
        self.agent(
            json!({
                "op":"set_workspace_slots", "workspace":workspace,
                "include_directories":include_directories, "slots":slots,
            }),
            "workspace_slots_set",
        ).await.with_context(|| {
            let setting = if slots == 0 { "unlimited slots".to_owned() } else { format!("{slots} slots") };
            format!("Toryo did not confirm {setting} for workspace scheduling")
        })?;
        Ok(())
    }

    pub async fn agent(&self, call: Value, reply: &str) -> Result<Value> {
        self.call("agent", call, reply).await
    }

    pub(crate) async fn timed_directory_open(&self, call: Value) -> Result<Value> {
        self.call("timed_directory_open", call, "workspace_info").await
    }

    async fn call(&self, scope: &str, call: Value, reply: &str) -> Result<Value> {
        let start = std::time::Instant::now();
        // Snapshotting the selected folder can outlast a connection deadline.
        let copies_tree = matches!(
            call["op"].as_str(),
            Some("observe_workspace" | "submit" | "develop" | "observe_directory_job" | "submit_directory_job" | "develop_directory")
        );
        let mut session = timeout(DEADLINE, self.connect(scope, call))
            .await
            .context("Timed out connecting to Toryo")??;
        let deadline = if copies_tree {
            Duration::from_secs(600)
        } else {
            DEADLINE
        };
        let connected = start.elapsed();
        // Only event/status traffic needs the larger native-event envelope.
        let limit = if matches!(reply, "document_snapshot" | "document_write" | "document_range") {
            MAX_REQUEST
        } else {
            MAX_REPLY
        };
        let response = timeout(deadline, read(&mut session.output, limit))
            .await
            .context("Timed out waiting for Toryo")?;
        if fuzukue_server_protocol::trace_ms() {
            eprintln!("toryo_call reply={reply} connect_send_ms={:.3} response_ms={:.3}",
                connected.as_secs_f64() * 1000., (start.elapsed() - connected).as_secs_f64() * 1000.);
        }
        response?.expect(reply)
    }

    #[cfg(unix)]
    pub(super) async fn selection_stream(&self, relative_path: &str, revision: &str) -> Result<Session> {
        timeout(DEADLINE, self.connect("agent", json!({
            "op":"read_selection_stream", "workspace":self.project_workspace,
            "relative_path":relative_path, "revision":revision,
        }))).await?
    }

    pub(super) async fn file_stream(&self, locator: &fuzukue_server_protocol::DocumentLocator, watch: bool) -> Result<Session> {
        let op = if watch { "watch_file_revision" } else { "read_file_stream" };
        timeout(DEADLINE, self.connect("agent", json!({
            "op":op, "workspace":locator.root_id, "relative_path":locator.relative_path,
        }))).await?
    }

    pub async fn events(&self, job: &str, after: Option<u64>) -> Result<Session> {
        timeout(
            DEADLINE,
            self.connect("agent", json!({"op":"events", "job":job, "after":after})),
        )
        .await
        .context("Timed out opening the Toryo event stream")?
    }

    async fn connect(&self, scope: &str, call: Value) -> Result<Session> {
        let from_file;
        let key = if let Some(key) = self.stdin_owner_key.as_deref() {
            key
        } else {
            from_file = tokio::fs::read_to_string(&self.owner_key_file)
                .await
                .with_context(|| {
                    format!(
                        "Read the Toryo owner key file {}",
                        self.owner_key_file.display()
                    )
                })?;
            from_file.trim_start_matches('\u{feff}').trim()
        };
        ensure!(!key.is_empty(), "The Toryo owner key file is empty");
        use fuzukue_server_protocol::negotiation::AGENT_START_DEADLINE;
        use toryo_core::local::TIMED_DIRECTORY_DEVELOPMENT;
        let required_capabilities: &[&str] = match call["op"].as_str() {
            Some("extend_agent_deadline") =>
                &[AGENT_START_DEADLINE, fuzukue_server_protocol::negotiation::AGENT_DEADLINE_EXTENSION],
            Some("open_directory") if scope == "timed_directory_open" =>
                &[DIRECTORY_JOB, AGENT_START_DEADLINE, TIMED_DIRECTORY_DEVELOPMENT,
                    DIRECTORY_MODE, INTEGRATION_QUEUE, JOB_ORCHESTRATION],
            Some("develop_directory") => &[DIRECTORY_JOB, AGENT_START_DEADLINE, TIMED_DIRECTORY_DEVELOPMENT],
            Some("submit_directory_job") if !call["input"]["start_before_ms"].is_null() =>
                &[DIRECTORY_JOB, AGENT_START_DEADLINE],
            Some("submit" | "develop" | "reconcile_submission" | "reconcile_development")
                if !call["input"]["start_before_ms"].is_null() => &[AGENT_START_DEADLINE],
            Some("open_directory") if call.get("for_job").is_some() => &[DIRECTORY_JOB],
            Some("write_document") if call["text"].is_object() => &[fuzukue_server_protocol::negotiation::LARGE_DOCUMENTS],
            Some("open_directory") if call.get("mode").is_some() => &[DIRECTORY_MODE],
            Some("observe_directory_job" | "submit_directory_job" | "start_directory_job") => &[DIRECTORY_JOB],
            Some("ordered_integration" | "observe_promotion") => &[JOB_ORCHESTRATION],
            Some("integration" | "integration_status" | "push") => &[INTEGRATION_QUEUE],
            Some("integration_preflight") => &[INTEGRATION_PREFLIGHT],
            Some("retry_integration") => &[INTEGRATION_RETRY],
            Some("prepare_conflict_resolution" | "reconcile_conflict_resolution") => &[CONFLICT_RESOLUTION],
            Some("read_selection_stream") => &[SELECTION_STREAM],
            Some("read_pdf_batch") => &[fuzukue_server_protocol::negotiation::PDF_BATCH],
            Some("read_file_stream" | "watch_file_revision") => &[FILE_STREAM],
            Some("locate_pdf" | "locate_source_in_pdf") => &[SYNCTEX_NAVIGATION],
            Some("search_citations" | "check_citations") => &[CITATIONS],
            Some("list_citation_literature") => &[CITATION_LITERATURE],
            Some("list_citation_locations") => &[CITATION_LOCATIONS],
            _ => &[],
        };
        let request = match scope {
            "agent" | "timed_directory_open" => json!({"op":"agent", "owner_key":key, "call":call}),
            _ => json!({"op":"owner_command", "owner_key":key, "command":call}),
        };
        let mut frame = serde_json::to_vec(&request)?;
        frame.push(b'\n');
        ensure!(
            frame.len() as u64 <= MAX_REQUEST,
            "Toryo request exceeds its 1 MiB frame limit"
        );

        #[cfg(test)]
        if required_capabilities == [SELECTION_STREAM] {
            if let Ok(stream) = TEST_SELECTION_HOST.try_with(|slot| slot.borrow_mut().take()) {
                let (reader, writer) = tokio::io::split(stream.context("Unexpected host read")?);
                return Session::start(reader, writer, None, &frame, required_capabilities).await;
            }
        }
        if let Some(connection) = &self.connection {
            use fuzukue_server_protocol::EnvironmentConnection;
            return match connection {
                EnvironmentConnection::ThisPc { endpoint } => {
                    #[cfg(unix)]
                    let stream = tokio::net::UnixStream::connect(endpoint).await?;
                    #[cfg(windows)]
                    let stream = toryo_core::local::connect_pipe(
                        &toryo_core::local::discover_pipe(std::path::Path::new(endpoint))?
                    ).await?;
                    let (reader, writer) = tokio::io::split(stream);
                    Session::start(reader, writer, None, &frame, required_capabilities).await
                }
                EnvironmentConnection::Wsl { distro, user, socket } => {
                    let mut command = Command::new("wsl.exe");
                    command.args(["--distribution", distro, "--user", user, "--exec",
                        &self.bridge, "--bridge", socket]);
                    #[cfg(windows)]
                    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
                    start_bridge(command, &frame, required_capabilities).await
                }
                EnvironmentConnection::Address { address, socket } => {
                    // SSH verifies the host and encrypts the owner authentication frame.
                    let socket = format!("'{}'", socket.replace('\'', "'\"'\"'"));
                    let mut command = Command::new("ssh");
                    command.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
                        "--", address, &format!("toryo-server --bridge {socket}")]);
                    #[cfg(windows)]
                    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
                    start_bridge(command, &frame, required_capabilities).await
                }
            };
        }

        #[cfg(windows)]
        if let Some(directory) = &self.management_directory {
            use toryo_core::local::{connect_pipe, discover_pipe};
            let path = discover_pipe(directory)?;
            let (reader, writer) = tokio::io::split(connect_pipe(&path).await?);
            return Session::start(reader, writer, None, &frame, required_capabilities).await;
        }

        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("wsl.exe");
            command.args([
                "--distribution",
                &self.distro,
                "--user",
                &self.user,
                "--exec",
                &self.bridge,
            ]);
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
            command
        };
        // Exercise the same bridge locally without wsl.exe when developing on Linux.
        #[cfg(not(windows))]
        let mut command = Command::new(&self.bridge);
        command.args(["--bridge", &self.socket]);
        start_bridge(command, &frame, required_capabilities).await
    }
}

async fn start_bridge(mut command: Command, frame: &[u8], required_capabilities: &[&'static str]) -> Result<Session> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Start the Toryo bridge")?;
    let output = child.stdout.take().expect("piped stdout");
    let input = child.stdin.take().expect("piped stdin");
    Session::start(output, input, Some(child), frame, required_capabilities).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn large_command_output_does_not_hide_the_next_cancellation() -> Result<()> {
        let progress = json!({"type":"agent_progress","value":{"cursor":943,"event":{
            "type":"native","method":"item/completed","details":{"item":{
                "type":"commandExecution","aggregatedOutput":"x\n".repeat(524288)
            }}
        }}});
        let mut stream = Session::from_frames(format!("{progress}\n{}\n{}\n",
            json!({"type":"agent_progress","value":{"cursor":944,"event":{"type":"state","state":"Cancelled"}}}),
            json!({"type":"end"})).into_bytes());
        assert_eq!(stream.next().await?.expect("agent_progress")?["cursor"], 943);
        stream.acknowledge(943).await?;
        assert_eq!(stream.next().await?.expect("agent_progress")?["event"]["state"], "Cancelled");
        assert_eq!(stream.next().await?.kind, "end");
        let mut oversized = Session::from_frames(vec![b' '; MAX_REPLY as usize + 1]);
        assert!(oversized.next().await.err().unwrap().to_string().contains("8 MiB"));
        Ok(())
    }

    #[test]
    fn refused_input_includes_the_relative_path_and_kind() {
        let error = RemoteError(json!({"InputRefused":{"path":"notes/latest","kind":"symlink"}}));
        assert_eq!(error.to_string(), "Toryo could not stage workspace input \"notes/latest\" (symlink) safely");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn acknowledgement_after_peer_closes_still_reads_end() -> Result<()> {
        let (client, peer) = tokio::net::UnixStream::pair()?;
        let (reader, writer) = client.into_split();
        let peer = tokio::spawn(async move {
            let mut peer = BufReader::new(peer);
            let offer = Hello::local(&[DURABLE_REPLAY, INTEGRATION_QUEUE, INTEGRATION_RETRY]);
            let greeting = json!({"type":"authenticated", "hello":offer});
            peer.get_mut().write_all(format!("{greeting}\n").as_bytes()).await?;
            let mut line = String::new();
            peer.read_line(&mut line).await?;
            let RequestHello { offer: client_offer, .. } = serde_json::from_str(&line)?;
            let ack = offer.negotiate(&client_offer).unwrap();
            peer.get_mut().write_all(format!("{}\n", json!({"type":"hello_ack", "value":ack})).as_bytes()).await?;
            line.clear();
            peer.read_line(&mut line).await?;
            peer.get_mut().write_all(b"{\"type\":\"agent_progress\",\"value\":{}}\n{\"type\":\"end\"}\n").await?;
            Ok::<_, anyhow::Error>(())
        });
        #[derive(Deserialize)]
        struct RequestHello { offer: Hello }
        let mut session = Session::start(reader, writer, None, b"{}\n", &[]).await?;
        peer.await??;
        assert_eq!(session.next().await?.kind, "agent_progress");
        session.acknowledge(1).await?;
        assert_eq!(session.next().await?.kind, "end");
        Ok(())
    }

    #[tokio::test]
    async fn integration_capability_is_required_before_sending_a_push() -> Result<()> {
        let (bridge, peer) = tokio::io::duplex(1024);
        let (input, output) = tokio::io::split(bridge);
        let previous = tokio::spawn(async move {
            let mut peer = BufReader::new(peer);
            peer.get_mut().write_all(b"{\"type\":\"authenticated\"}\n").await?;
            let mut request = String::new();
            assert_eq!(peer.read_line(&mut request).await?, 0);
            Ok::<_, std::io::Error>(())
        });
        let result = Session::start(input, output, None, b"{\"op\":\"push\"}\n", &[INTEGRATION_QUEUE]).await;
        assert!(matches!(result, Err(error) if error.is::<MissingCapability>()));
        timeout(Duration::from_secs(3), previous).await???;
        Ok(())
    }

    #[tokio::test]
    async fn previous_toryo_greeting_keeps_the_bridge_on_the_legacy_wire() -> Result<()> {
        let (bridge, peer) = tokio::io::duplex(1024);
        let (input, output) = tokio::io::split(bridge);
        let previous = tokio::spawn(async move {
            let mut peer = BufReader::new(peer);
            peer.get_mut()
                .write_all(b"{\"type\":\"authenticated\"}\n")
                .await?;
            let mut request = String::new();
            peer.read_line(&mut request).await?;
            assert_eq!(request, "{\"op\":\"status\",\"job\":\"fixture\"}\n");
            peer.get_mut().write_all(b"{\"type\":\"end\"}\n").await?;
            // The old stream permits EOF after the request. It expects no ACK.
            request.clear();
            assert_eq!(peer.read_line(&mut request).await?, 0);
            Ok::<_, std::io::Error>(())
        });
        let mut session = Session::start(
            input,
            output,
            None,
            b"{\"op\":\"status\",\"job\":\"fixture\"}\n",
            &[],
        )
        .await?;
        session.acknowledge(1).await?;
        assert_eq!(session.next().await?.kind, "end");
        drop(session);
        timeout(Duration::from_secs(3), previous).await???;
        Ok(())
    }
}
