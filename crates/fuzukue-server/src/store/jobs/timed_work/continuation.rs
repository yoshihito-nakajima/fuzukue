//! An append is a one-shot direct instruction, never another time budget.
//! Admission pins the exact tail and TODOs before a racing completion can
//! release the window. The local desk consumes it through the same MCP tool.
use super::authorization::direct;
use super::*;
use regex::Regex;
use std::sync::LazyLock;

pub(super) const MAX_STAGES: usize = 64;
const USAGE_APPEND: &str =
    "同じ目的の未着手 TODO を順に指定する（例 /timed-work append ref:#3 #4、元の段階を含めて最大 64 件）";
const CLOSED: &str = "追加できる実行中の時間枠がない。終了・停止した依頼は再開できない";
const PURPOSE: &str = "全段階に共通の対象名が必要（例「合成本：第1章」「合成本：第2章」）";

static JAPANESE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:今|現在)の時間枠に\s*(.+?)\s*を(?:順に)?追加して(?:ね|ください)?[。！]?$").unwrap()
});
static CHAPTERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^第([0-9]+)章(?:から第([0-9]+)章まで)?$").unwrap());
static VOLUME_CHAPTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^第([1-9][0-9]*)巻の?第([1-9][0-9]*)章$").unwrap());

fn arguments(text: &str) -> Option<&str> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("/timed-work") {
        return rest
            .trim_start()
            .strip_prefix("append")
            .filter(|_| text.split_whitespace().nth(1) == Some("append"))
            .map(str::trim);
    }
    if let Some(args) = text
        .strip_prefix("append ")
        .and_then(|s| s.strip_suffix(" to the current window"))
    {
        return Some(args);
    }
    JAPANESE.captures(text)?.get(1).map(|m| m.as_str())
}

pub(crate) fn is_append(text: &str) -> bool {
    arguments(text).is_some()
}

// The shared label is only a restriction. It cannot select new work on its
// own. Never use spec text, fuzzy prefixes, history or adjacent TODO IDs.
fn parts(title: &str) -> Option<(&str, &str)> {
    for separator in ["：", ": ", " / ", " - ", " の", "の第", " 第", " Chapter "] {
        if let Some((name, _)) = title.split_once(separator) {
            let label = match separator {
                "の第" | " 第" => &title[..name.len() + separator.len() - '第'.len_utf8()],
                " Chapter " => &title[..name.len() + 1],
                _ => &title[..name.len() + separator.len()],
            };
            let task = title[label.len()..].trim();
            if !name.trim().is_empty() && !task.is_empty() {
                return Some((label, task));
            }
        }
    }
    None
}

fn label_of(item: &Value) -> Result<&str> {
    Ok(parts(item["title"].as_str().context(PURPOSE)?)
        .context(PURPOSE)?
        .0)
}

pub(super) fn common_label(items: &Value) -> Result<&str> {
    let items = items.as_array().context(PURPOSE)?;
    let label = label_of(items.first().context(PURPOSE)?)?;
    for item in &items[1..] {
        ensure!(label_of(item)? == label, PURPOSE);
    }
    Ok(label)
}

fn resolve(
    tx: &Transaction<'_>,
    thread: &str,
    text: &str,
    label: &str,
    tail: &str,
) -> Result<Vec<(i64, bool)>> {
    ensure!(!text.contains(['\n', '\r']), USAGE_APPEND);
    let args = arguments(text).context(USAGE_APPEND)?;
    if args.starts_with(['#', 'r']) {
        return parse_ids(args.split_ascii_whitespace(), MAX_STAGES).context(USAGE_APPEND);
    }
    let (_, task) = parts(tail).context(PURPOSE)?;
    let volume = VOLUME_CHAPTER.captures(task);
    let (first, last) = if matches!(args, "次の章" | "次章") {
        let chapter = CHAPTERS
            .captures(task)
            .filter(|c| c.get(2).is_none())
            .and_then(|c| c.get(1))
            .or_else(|| volume.as_ref().and_then(|c| c.get(2)))
            .context(PURPOSE)?;
        let next = chapter.as_str().parse::<u32>()?.checked_add(1).context(USAGE_APPEND)?;
        (next, next)
    } else {
        let range = CHAPTERS.captures(args).context(USAGE_APPEND)?;
        let first = range[1].parse::<u32>()?;
        (
            first,
            range
                .get(2)
                .map(|m| m.as_str().parse())
                .transpose()?
                .unwrap_or(first),
        )
    };
    ensure!(
        first > 0 && first <= last && last - first < MAX_STAGES as u32,
        USAGE_APPEND
    );
    let mut find = tx.prepare_cached(
        "SELECT id FROM thread_todos WHERE thread_id=?1 AND text IN (?2,?3) LIMIT 2",
    )?;
    (first..=last)
        .map(|number| {
            let chapter = format!("第{number}章");
            let (title, alternate) = match volume.as_ref() {
                Some(v) => (
                    format!("{label}第{}巻{chapter}", &v[1]),
                    format!("{label}第{}巻の{chapter}", &v[1]),
                ),
                None => (format!("{label}{chapter}"), format!("{label}{chapter}")),
            };
            let ids = find
                .query_map(params![thread, title, alternate], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(ids.len() == 1, "第{number}章を一意に特定できない");
            Ok((ids[0], false))
        })
        .collect()
}

struct Window {
    origin: i64,
    deadline: i64,
    scope: Value,
    tail: String,
    added: Value,
}

// Run both at admission and inside the write transaction that consumes the
// offer. A successful last stage is allowed only for an already pinned offer.
fn window(tx: &Transaction<'_>, thread: &str, text: &str, now: i64) -> Result<Window> {
    let (origin, deadline, route): (i64, i64, String) = tx
        .query_row(
            "SELECT origin,deadline_ms,route FROM timed_work WHERE thread_id=?1 AND released=0
         AND stopped IS NULL AND report IS NULL AND reported_cursor IS NULL AND deadline_ms>?2",
            params![thread, now],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .context(CLOSED)?;
    let scope: Value = serde_json::from_str(&route)?;
    let label = common_label(&scope["targets"])?;
    let rows = stages(tx, thread, origin)?;
    let tail = rows.last().context(CLOSED)?;
    ensure!(
        rows.iter().all(|s| s["blocked"] == false
            && !matches!(
                s["state"].as_str(),
                Some("dependency_held" | "failed" | "cancelled" | "cancelling")
            )
            && s["integration"] != "stopped"),
        "未解決の確認または停止中の段階がある"
    );
    let tail_title: String = tx.query_row(
        "SELECT text FROM thread_todos WHERE thread_id=?1 AND id=?2",
        params![thread, tail["todo_id"].as_i64()],
        |r| r.get(0),
    )?;
    let ids = resolve(tx, thread, text, label, &tail_title)?;
    ensure!(rows.len() + ids.len() <= MAX_STAGES, USAGE_APPEND);
    let added = targets(tx, thread, &ids)?;
    for item in added.as_array().context(USAGE_APPEND)? {
        ensure!(label_of(item)? == label, PURPOSE);
        ensure!(
            !rows.iter().any(|row| row["todo_id"] == item["id"]),
            "登録済みの段階"
        );
        check_target(tx, thread, item["id"].as_i64().context(USAGE_APPEND)?)?;
    }
    Ok(Window {
        origin,
        deadline,
        scope,
        tail: tail["job_id"].as_str().context(CLOSED)?.into(),
        added,
    })
}

pub(crate) fn capture_append(tx: &Transaction<'_>, thread: &str, cursor: i64, text: &str) -> Result<()> {
    let capture = direct(tx, thread, cursor).and_then(|(_, now)| window(tx, thread, text, now));
    match capture {
        Ok(w) => {
            tx.execute(
                "INSERT INTO timed_appends(thread_id,cursor,origin,deadline_ms,after_job_id,targets,state)
                 VALUES(?1,?2,?3,?4,?5,?6,'pending')",
                params![thread, cursor, w.origin, w.deadline, w.tail, w.added.to_string()],
            )?;
        }
        Err(error) if error.is::<rusqlite::Error>() => return Err(error),
        Err(error) => {
            // A rejected instruction stays a local reply, never a fallback delegate.
            tx.execute(
                "UPDATE turns SET work=?3 WHERE thread_id=?1 AND cursor=?2",
                params![
                    thread,
                    cursor,
                    json!({"timed_append_error":error.to_string()}).to_string()
                ],
            )?;
        }
    }
    Ok(())
}

impl Store {
    pub(crate) fn append_timed_work(
        &self,
        thread: &str,
        cursor: i64,
        settings: &crate::settings::Settings,
        now: i64,
    ) -> Result<Value> {
        self.write(|tx| {
            ensure!(
                live_origin(tx, thread)? == cursor,
                "追加を依頼したターンが終了した"
            );
            let (text, started) = direct(tx, thread, cursor)?;
            let now = now.max(crate::jobs::overview::now_ms());
            ensure!(started <= now && is_append(&text), "直接の追加指示が必要");
            let (origin, deadline, tail, targets, state): (i64, i64, String, String, String) = tx
                .query_row(
                    "SELECT origin,deadline_ms,after_job_id,targets,state FROM timed_appends
                 WHERE thread_id=?1 AND cursor=?2 AND state IN ('pending','used')",
                    params![thread, cursor],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?
                .context("有効な追加指示がない")?;
            ensure!(now < deadline, CLOSED);
            if state == "pending" {
                let w = window(tx, thread, &text, now)?;
                ensure!(
                    origin == w.origin
                        && deadline == w.deadline
                        && tail == w.tail
                        && w.added == serde_json::from_str::<Value>(&targets)?,
                    "追加先または TODO が変更された"
                );
                let (original, _) = direct(tx, thread, origin)?;
                let directory = original_directory(tx, thread, origin, &original, &w.scope)?;
                let route = settings.workspace(Some(w.scope["workspace"].as_str().context(CLOSED)?))?;
                let expected = match directory.as_ref() {
                    Some(grant) => directory_route_scope(&route, grant),
                    None => route_scope(&route),
                };
                ensure!(
                    matches_scope(&w.scope, expected),
                    "元の環境・作業先・テストが変更された"
                );
                if directory.is_none() && w.scope.get("project_policy").is_none() {
                    // Also fence subsequent changes on a still-active v29 project.
                    tx.execute(
                        "UPDATE timed_work SET route=json_set(route,'$.project_policy',json(?3))
                         WHERE thread_id=?1 AND origin=?2",
                        params![thread, origin, route_scope(&route)["project_policy"].to_string()],
                    )?;
                }
                enqueue_stages(
                    tx,
                    thread,
                    origin,
                    &w.scope,
                    &w.added,
                    Some(tail),
                    settings.chat_defaults().max_active_jobs_per_thread,
                )?;
                tx.execute(
                    "UPDATE timed_appends SET state='used' WHERE thread_id=?1 AND cursor=?2",
                    params![thread, cursor],
                )?;
                ensure!(crate::jobs::overview::now_ms() < deadline, CLOSED);
            }
            let mut status = origin_snapshot(tx, thread, origin, now)?.context(CLOSED)?;
            add_reports(tx, thread, now, &mut status)?;
            Ok(status)
        })
    }
}

// Keep the initial allocation byte-for-byte independent of later grants.
pub(super) fn appended_target(
    conn: &Connection,
    job: &WorkerJob,
    todo: i64,
    deadline: i64,
    parent: Option<&str>,
) -> Result<Value> {
    let (cursor, target): (i64, String) = conn
        .query_row(
            "SELECT a.cursor,t.value FROM timed_appends a,json_each(a.targets) t
         WHERE a.thread_id=?1 AND a.origin=?2 AND a.state='used' AND a.deadline_ms=?3
           AND json_extract(t.value,'$.id')=?4 AND (t.key!=0 OR a.after_job_id=?5)",
            params![job.thread_id, job.origin, deadline, todo, parent],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .context("Missing timed continuation grant")?;
    let (text, _) = direct(conn, &job.thread_id, cursor)?;
    ensure!(is_append(&text), "Missing direct append instruction");
    Ok(serde_json::from_str(&target)?)
}

pub(crate) fn finish_append(tx: &Transaction<'_>, thread: &str, cursor: i64) -> Result<()> {
    if let Some(origin) = tx
        .query_row(
            "UPDATE timed_appends SET state='revoked' WHERE thread_id=?1 AND cursor=?2
         AND state='pending' RETURNING origin",
            params![thread, cursor],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        release_if_done(tx, thread, origin)?;
    }
    Ok(())
}

pub(super) fn revoke_pending(tx: &Transaction<'_>, thread: &str, todo: Option<i64>) -> Result<()> {
    if let Some(cursor) = tx
        .query_row(
            "SELECT cursor FROM timed_appends WHERE thread_id=?1 AND state='pending'
         AND (?2 IS NULL OR EXISTS(SELECT 1 FROM json_each(targets) WHERE json_extract(value,'$.id')=?2))",
            params![thread, todo],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        finish_append(tx, thread, cursor)?;
    }
    Ok(())
}

pub(super) fn cancel(tx: &Transaction<'_>, thread: &str, cursor: i64) -> Result<()> {
    finish_append(tx, thread, cursor)?;
    if let Some(origin) = tx
        .query_row(
            "SELECT origin FROM timed_appends WHERE thread_id=?1 AND cursor=?2 AND state='used'",
            params![thread, cursor],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        stop_origin(tx, thread, origin, "追加の依頼が取り消された", true)?;
    }
    Ok(())
}
