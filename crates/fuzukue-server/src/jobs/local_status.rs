//! Explicit, read-only snapshot requests need no model, tools or title generation.
use super::{json, Result, Server, Turn, Value};

const LIMIT: usize = 50;

// A tool hint, not a command handler. The desk must still determine intent
// and obtain the usual shell and local file permissions. Keep it out of
// other turns, in particular worker reports and external messages.
pub(super) fn daily_report_hint(home: &std::path::Path, text: &str) -> Option<&'static str> {
    let report = text.contains("作業記録")
        || (text.contains("記録") && (text.contains("今日") || text.contains("全件")))
        || text.contains("daily work report")
        || text.trim().starts_with("/daily-report");
    if !report || !home.ends_with(".fuzukue-dev/server") {
        return None;
    }
    let scripts = home.parent()?.join("work-report");
    if !scripts.join("daily-work-report.py").is_file() || !scripts.join("codex-turn-report.py").is_file() {
        return None;
    }
    Some("Only for a requested local all-activity export, use python3 -I -B \"$HOME/.fuzukue-dev/work-report/daily-work-report.py\" --today (or --date YYYY-MM-DD, JST). Includes all local Codex, desk and worker timings, not bodies. Use the counts and saved path; don't reread logs or upload. No write for questions or plan mode.")
}

fn command(text: &str) -> Option<(&'static str, bool)> {
    let text = text.trim();
    if text.len() > 128 || text.contains(['\n', '\r']) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    match lower.as_str() {
        "/todos" | "list open todos" => Some(("todos", false)),
        "/jobs" | "list active jobs" => Some(("jobs", false)),
        _ => {
            let normalized = lower.replace([' ', '　'], "");
            match normalized.trim_end_matches(['？', '?', '。']) {
                "todo一覧"
                | "todoの一覧"
                | "todo一覧を見せて"
                | "未完了のtodoを見せて"
                | "未完了のtodo一覧"
                | "未完了のtodoは"
                | "残りのtodo"
                | "残りのtodoは"
                | "残っているtodoは"
                | "残っているtodoを見せて"
                | "残っているtodoを確認して"
                | "残っているtodo一覧"
                | "残ってるtodoは" => Some(("todos", true)),
                "ジョブ一覧" | "ジョブの一覧" | "未完了のジョブ一覧" => {
                    Some(("jobs", true))
                }
                _ => None,
            }
        }
    }
}

pub(super) fn reply(server: &Server, turn: &Turn) -> Result<Option<(String, Value)>> {
    if turn.source() != "user" || !turn.attachments.is_empty() || turn.work.is_some() {
        return Ok(None);
    }
    let Some((kind, ja)) = command(&turn.text) else {
        return Ok(None);
    };
    if server.store.turn_document(turn)?.is_some() {
        return Ok(None);
    }
    let rows = if kind == "todos" {
        server.store.prompt_todos(&turn.thread_id)?
    } else {
        server
            .store
            .dispatch_context(&turn.thread_id, &server.settings.chat_defaults())?["jobs"]
            .take()
    };
    Ok(Some(render(
        rows.as_array().expect("list snapshot"),
        kind,
        ja,
    )))
}

fn render(rows: &[Value], kind: &str, ja: bool) -> (String, Value) {
    let heading = match (kind, ja) {
        ("todos", true) => "このチャットの未完了 TODO",
        ("todos", false) => "Open TODOs in this chat",
        (_, true) => "このチャットの未完了ジョブ（下書き含む）",
        (_, false) => "Open jobs in this chat (including drafts)",
    };
    let mut text = format!("{heading} ({})", rows.len());
    let mut ids = Vec::new();
    for row in rows.iter().take(LIMIT) {
        ids.push(&row["id"]);
        let state = if row["waiting"] == true {
            "waiting"
        } else {
            row["state"].as_str().unwrap_or("?")
        };
        let label = match (ja, state) {
            (true, "todo") => "未着手",
            (true, "doing") => "進行中",
            (true, "waiting") => "保留",
            (true, "draft") => "下書き",
            (true, "cancelling") => "停止処理中",
            (true, "approval") => "承認待ち",
            (true, "question") => "回答待ち",
            (true, "running") => "実行中",
            (true, "queued") => "開始待ち",
            _ => state,
        };
        let (id, name) = if kind == "todos" {
            (format!("#{}", row["id"]), &row["text"])
        } else {
            (
                row["id"].as_str().unwrap_or("?").to_owned(),
                &row["workspace"],
            )
        };
        // Keep arbitrary titles inside one literal span, including links and code.
        let title = name.as_str().unwrap_or_default();
        let mut plain: String = title
            .chars()
            .take(160)
            .map(|c| match c {
                '`' => '｀',
                c if c.is_control() => ' ',
                _ => c,
            })
            .collect();
        if title.chars().nth(160).is_some() {
            plain.push('…');
        }
        text.push_str(&format!("\n- {id} [{label}] `{plain}`"));
    }
    if rows.len() > LIMIT {
        text.push_str(if ja {
            "\n先頭の50件を表示中"
        } else {
            "\nShowing the first 50 entries"
        });
    }
    (text, json!({"local_status":{ "list":kind, "ids":ids }}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_relevant_requests_see_installed_daily_report_hint() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dev = dir.path().join(".fuzukue-dev");
        let home = dev.join("server");
        let scripts = dev.join("work-report");
        std::fs::create_dir_all(&scripts)?;
        let request = "今日の記録を全件残して";
        assert!(daily_report_hint(&home, request).is_none());
        for name in ["daily-work-report.py", "codex-turn-report.py"] {
            std::fs::write(scripts.join(name), "")?;
        }
        assert!(daily_report_hint(&home, request).unwrap().contains("--today"));
        assert!(daily_report_hint(&home, "今日の予定").is_none());
        assert!(daily_report_hint(&dir.path().join("server"), request).is_none());
        Ok(())
    }

    #[test]
    fn lookup_is_exact_and_remembers_only_the_shown_ids() {
        for text in [
            "/stop #1",
            "TODO一覧を見て進めて",
            "TODO 一覧\n質問",
            "/jobs cancel",
            "今何してる？",
            "残っている TODO を確認して、対応して",
            "残りのTODOは全部直して",
            "残りの\nTODO",
            "未完了の TODO は #4 だけ？",
            "進行中のジョブは止めて",
        ] {
            assert_eq!(command(text), None);
        }
        for query in [
            "TODO一覧",
            "残っている TODO は？",
            "残りの　todo",
            "未完了の TODO を見せて。",
        ] {
            assert_eq!(command(query), Some(("todos", true)));
        }
        assert_eq!(command("未完了のジョブ一覧"), Some(("jobs", true)));
        assert_eq!(command("/jobs"), Some(("jobs", false)));
        let rows: Vec<_> = (1..=51)
            .map(|id| json!({"id":id,"text":"x\n`link`","waiting":true}))
            .collect();
        let (text, work) = render(&rows, "todos", true);
        assert!(text.contains("#1 [保留] `x ｀link｀`"));
        assert!(!text.contains("#51"));
        assert_eq!(work["local_status"]["ids"][49], 50);
        assert!(work["local_status"]["ids"][50].is_null());
        assert!(!work.to_string().contains("link"));
    }
}
