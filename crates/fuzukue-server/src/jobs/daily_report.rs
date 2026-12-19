//! Explicit local exports in the owner's Dev profile. No shell or model.
use super::{PermissionMode, Result, Server, Turn};
use anyhow::{Context, ensure};
use std::{fs, path::Path, process::Stdio, time::Duration};

// Use the implementation shipped with this binary. Never execute files from
// the chat, its workspace or a mutable copy of the installed helper scripts.
const REPORT: &[u8] = include_bytes!("../../../../scripts/daily-work-report.py");
const PARSER: &[u8] = include_bytes!("../../../../scripts/codex-turn-report.py");

fn requested(turn: &Turn) -> bool {
    turn.source() == "user"
        && turn.permission_mode == PermissionMode::AllowAll
        && turn.attachments.is_empty()
        && turn.work.is_none()
        && matches!(
            turn.text.trim(),
            "/daily-report"
                | "今日の作業記録を全件残して"
                | "今日の作業記録を全部残して"
                | "今日の作業記録を、失敗や中断も含めて全部残して"
        )
}

#[derive(serde::Deserialize)]
struct Counts {
    receipts: u64,
    jobs: u64,
    turns: u64,
    calls: u64,
    invalid: u64,
    directory: String,
}

async fn export(home: &Path) -> Result<Counts> {
    let reports = home.join("Fuzukue-Reports");
    if reports.try_exists()? {
        ensure!(
            reports.symlink_metadata()?.is_dir(),
            "Invalid report directory"
        );
    }
    let stage = tempfile::tempdir()?;
    let script = stage.path().join("daily-work-report.py");
    fs::write(&script, REPORT)?;
    fs::write(stage.path().join("codex-turn-report.py"), PARSER)?;
    let output = tokio::process::Command::new("/usr/bin/python3")
        .args(["-I", "-B", "-S"])
        .arg(script)
        .arg("--today")
        .current_dir(stage.path())
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("LC_CTYPE", "UTF-8")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    ensure!(output.status.success(), "Local report failed");
    let counts: Counts = serde_json::from_slice(&output.stdout)?;
    let name = counts
        .directory
        .strip_prefix("~/Fuzukue-Reports/")
        .context("Missing output")?;
    ensure!(
        name.bytes().all(|b| b.is_ascii_digit() || b == b'-')
            && reports.join(name).join("SHA256SUMS").is_file(),
        "Invalid report output"
    );
    Ok(counts)
}

pub(super) async fn try_run(server: &Server, turn: &Turn) -> Result<bool> {
    if !requested(turn) {
        return Ok(false);
    }
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Ok(false);
    };
    if !home.is_absolute()
        || server.home != home.join(".fuzukue-dev/server")
        || !home
            .join(".fuzukue-dev/work-report/daily-work-report.py")
            .is_file()
        || server.store.turn_document(turn)?.is_some()
    {
        return Ok(false);
    }
    let export = tokio::time::timeout(Duration::from_secs(60), export(&home));
    tokio::pin!(export);
    let mut cancel = tokio::time::interval(Duration::from_millis(250));
    let result = loop {
        tokio::select! {
            _ = cancel.tick() => if server.store.cancel_requested(turn)? { break None; },
            result = &mut export => break Some(result),
        }
    };
    if result.is_none() || server.store.cancel_requested(turn)? {
        super::finish_desk(server, turn, "cancelled", Vec::new())?;
        return Ok(true);
    }
    let (status, text) = match result {
        Some(Ok(Ok(counts))) => {
            let mut text = format!(
                "今日の作業記録を `{}/一覧.md` に保存したよ。\n\n受付 {} 件、作業役のジョブ {} 件、計測 {} ターン、使用量の記録 {} 件。進行中の依頼は集計時点までの記録だよ。",
                counts.directory, counts.receipts, counts.jobs, counts.turns, counts.calls
            );
            if counts.invalid > 0 {
                text.push_str(&format!(" 読み取れなかった行が {} 件あるよ。", counts.invalid));
            }
            ("completed", text)
        }
        _ => ("failed", "日次集計の完了を確認できなかったよ。Python 3 と記録元、保存先の空き容量を確認してねぇ。".into()),
    };
    super::finish_desk(
        server,
        turn,
        status,
        vec![super::Event::ReplyDelta {
            text,
            document_edit: None,
        }],
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_owner_requests_export() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = crate::store::Store::open(&tmp.path().join("db"))?;
        let thread = db
            .create_with_permission("Reports", PermissionMode::AllowAll)?
            .id;
        db.admit(&thread, "request", "今日の作業記録を全件残して")?;
        let mut turn = db.active_turn(&thread)?.unwrap();
        assert!(requested(&turn));
        for text in [
            "今日の作業記録を全件残してもいい？",
            "/daily-report --output /tmp",
            "/daily-report\nstop",
        ] {
            turn.text = text.to_owned();
            assert!(!requested(&turn));
        }
        turn.text = "/daily-report".into();
        assert!(requested(&turn));
        for request in ["scheduled:1", "worker:1", "external:1"] {
            turn.request_id = request.into();
            assert!(!requested(&turn));
        }
        turn.request_id = "request".into();
        for mode in [
            PermissionMode::Plan,
            PermissionMode::Confirm,
            PermissionMode::AcceptEdits,
        ] {
            turn.permission_mode = mode;
            assert!(!requested(&turn));
        }
        Ok(())
    }

    #[tokio::test]
    async fn isolated_report_uses_the_selected_profile() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let server = tmp.path().join(".fuzukue-dev/server");
        fs::create_dir_all(&server)?;
        let db = crate::store::Store::open(&server.join("conversations.sqlite3"))?;
        let thread = db.create("Report")?.id;
        db.admit(&thread, "request", "PRIVATE MESSAGE")?;
        let counts = export(tmp.path()).await?;
        assert_eq!(
            (counts.receipts, counts.jobs, counts.turns, counts.calls),
            (1, 0, 0, 0)
        );
        let path = tmp
            .path()
            .join(counts.directory.strip_prefix("~/").unwrap());
        assert_eq!(fs::read_dir(&path)?.count(), 7);
        assert!(!fs::read_to_string(path.join("一覧.md"))?.contains("PRIVATE MESSAGE"));
        Ok(())
    }
}
