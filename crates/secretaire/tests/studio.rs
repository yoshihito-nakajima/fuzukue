//! Exercise the real loopback boundary against disposable, synthetic projects.
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn put(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn cli() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_secretaire"));
    cmd.arg("research-harness")
        .env("PATH", "")
        .stdin(Stdio::null());
    cmd
}

struct Studio {
    child: Child,
    host: String,
    token: String,
}
impl Drop for Studio {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Studio {
    fn start(root: &Path, family: &str, args: &[&str]) -> Self {
        let mut child = cli()
            .args(["studio", family, "--root"])
            .arg(root)
            .args(args)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut url = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut url)
            .unwrap();
        let (host, token) = url
            .trim()
            .strip_prefix("http://")
            .unwrap()
            .split_once("/#")
            .unwrap();
        assert!(host.starts_with("127.0.0.1:"));
        assert_eq!(token.len(), 64);
        Self {
            child,
            host: host.to_owned(),
            token: token.to_owned(),
        }
    }
    fn http(
        &self,
        method: &str,
        path: &str,
        host: &str,
        origin: &str,
        token: &str,
        body: &str,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(stream,"{method} {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{origin}\r\nX-Fuzukue-Session: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let status = answer.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, answer)
    }
    fn api(&self, body: Value, status: u16) -> Value {
        let (actual, answer) = self.http(
            "POST",
            "/api",
            &self.host,
            &self.host,
            &self.token,
            &body.to_string(),
        );
        assert_eq!(actual, status, "{answer}");
        serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
    }
}

const SOURCE:&str="---\r\nid: toy\r\nkind: definition\r\nstatus: stated\r\nx: 1 # keep\r\n---\r\n## Statement\r\nA synthetic set.\r\n";
const CARD: &str = "cards/def/toy.md";

#[test]
fn only_the_launch_session_can_preview_and_save_selected_cards() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    put(
        &root,
        "harness.toml",
        "[build]\npdf_command = ['must-never-run']\n",
    );
    put(&root, CARD, SOURCE);
    put(&root, "cards/def/other.md", &SOURCE.replace("toy", "other"));
    put(
        &root,
        "structure.yaml",
        "sections:\n- title: A toy paper\n  items: [toy, other]\n",
    );
    put(&root, "reviews/prior.md", "Private");
    let s = Studio::start(&root, "writing", &["toy"]);
    let (code, html) = s.http("GET", "/", &s.host, &s.host, "", "");
    assert_eq!(code, 200);
    assert!(html.contains("default-src 'none'") && html.contains("no-store"));
    assert!(!html.contains(&s.token) && !html.contains("synthetic"));
    assert_eq!(
        s.http("GET", "/harness.toml", &s.host, &s.host, &s.token, "")
            .0,
        404
    );
    for (host, origin, token) in [
        ("other.invalid", s.host.as_str(), s.token.as_str()),
        (s.host.as_str(), "other.invalid", s.token.as_str()),
        (s.host.as_str(), s.host.as_str(), "wrong"),
    ] {
        assert_eq!(
            s.http("POST", "/api", host, origin, token, r#"{"action":"open"}"#)
                .0,
            403
        );
    }
    assert_eq!(s.api(json!({"action":"open"}), 200)["ids"], json!(["toy"]));
    for id in ["other", "../toy", "--help"] {
        s.api(json!({"action":"inspect","id":id}), 422);
    }
    let info = s.api(json!({"action":"inspect","id":"toy"}), 200);
    assert_eq!(info["content"], SOURCE);
    let next = SOURCE.replace("synthetic", "new");
    let mut body =
        json!({"action":"preview","id":"toy","revision":info["revision"],"content":next});
    let preview = s.api(body.clone(), 200);
    assert_eq!(preview["valid"], true);
    assert!(preview["html"].as_str().unwrap().contains("new"));
    assert_eq!(fs::read_to_string(root.join(CARD)).unwrap(), SOURCE);
    body["action"] = "save".into();
    let mut bad = body.clone();
    bad["content"] = next.replace("# keep", "# changed").into();
    s.api(bad, 422);
    let receipt = s.api(body.clone(), 200);
    assert_eq!(receipt["changed"], true);
    assert_eq!(fs::read_to_string(root.join(CARD)).unwrap(), next);
    s.api(body, 409);
    let mut note = json!({"action":"note","id":"toy","revision":info["revision"],"text":"A comment","quote":"new"});
    s.api(note.clone(), 409);
    note["revision"] = receipt["revision"].clone();
    let a = s.api(note.clone(), 200);
    let b = s.api(note, 200);
    assert_ne!(a["path"], b["path"]);
    assert!(fs::read_to_string(root.join(a["path"].as_str().unwrap()))
        .unwrap()
        .contains("A comment"));
    assert_eq!(
        fs::read_to_string(root.join("reviews/prior.md")).unwrap(),
        "Private"
    );
    assert!(!root.join("paper").exists());
    assert!(!root.join("html").exists());
}

#[test]
fn slide_preview_and_comments_are_bound_to_the_checked_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let cfg = "talk/slide-harness.toml";
    put(&root, cfg, "plan='PLAN.md'\n[html]\nslides='html'\n");
    put(
        &root,
        "talk/PLAN.md",
        "- **1. Start**\n  - **Slide ID**: \x60z\x60\n  - **Structural**: Opening\n",
    );
    put(
        &root,
        "talk/html/z.html",
        r#"<p data-target="eq" onclick="alert(1)">Text</p>"#,
    );
    let setup = cli()
        .args(["slide", "--root"])
        .arg(&root)
        .args(["anchor", cfg, "--all", "--html"])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let old = "talk/reviews/html-comments/existing.json";
    let record = r#"{"slide":"z","version":"0000000000000000","state":"resolved","created":"yesterday","text":"old"}"#;
    put(&root, old, record);
    let s = Studio::start(&root, "slide", &[cfg]);
    let page = s.api(json!({"action":"open"}), 200);
    assert_eq!(page["frames"][0]["targets"], json!(["eq"]));
    let html = page["html"].as_str().unwrap();
    assert!(html.contains("old") && !html.contains("onclick"));
    let mut note = json!({"action":"note","id":"z","revision":page["revision"],"target":"missing","text":"<script>private</script>","point":[0.25,0.5]});
    s.api(note.clone(), 422);
    note["target"] = "eq".into();
    let response = s.api(note.clone(), 200);
    assert!(root.join(response["path"].as_str().unwrap()).is_file());
    s.api(note.clone(), 409);
    let updated = s.api(json!({"action":"open"}), 200);
    let html = updated["html"].as_str().unwrap();
    assert!(
        html.contains("25.0%")
            && html.contains("&lt;script&gt;private")
            && html.contains("スライド同版")
    );
    note["revision"] = updated["revision"].clone();
    put(&root, "talk/html/z.html", "<p>new version</p>");
    s.api(note, 409);
    assert_eq!(fs::read_to_string(root.join(old)).unwrap(), record);
    assert_eq!(
        fs::read_dir(root.join("talk/reviews/html-comments"))
            .unwrap()
            .count(),
        2
    );
    assert!(!fs::read_dir(root).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".studio-")));
}
