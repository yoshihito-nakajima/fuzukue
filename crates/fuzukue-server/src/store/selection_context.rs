//! Store private projections separately from replayable coordinates.
use super::*;
use fuzukue_server_protocol::source_reference::SourceReference;

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS turn_selections (
            thread_id TEXT NOT NULL, cursor INTEGER NOT NULL,
            projection TEXT NOT NULL, jpeg BLOB,
            PRIMARY KEY(thread_id,cursor),
            FOREIGN KEY(thread_id,cursor) REFERENCES turns(thread_id,cursor) ON DELETE CASCADE
        );",
    )?;
    Ok(())
}

pub(crate) struct FrozenSelection {
    pub reference: SourceReference,
    pub data: Value,
    pub jpeg: Option<Vec<u8>>,
}

impl FrozenSelection {
    pub(super) fn save(&self, tx: &Transaction<'_>, thread: &str, cursor: i64) -> Result<()> {
        tx.execute(
            "INSERT INTO turn_selections VALUES (?1,?2,?3,?4)",
            params![thread, cursor, self.data.to_string(), self.jpeg],
        )?;
        Ok(())
    }
}

pub(super) fn matches_target(
    conn: &Connection,
    thread: &str,
    cursor: Option<i64>,
    selection: Option<&FrozenSelection>,
) -> Result<bool> {
    let Some(cursor) = cursor else {
        return Ok(selection.is_none());
    };
    let target: Option<String> = conn.query_row(
        "SELECT json_extract(body,'$.selection') FROM events WHERE thread_id=?1 AND cursor=?2",
        params![thread, cursor],
        |row| row.get(0),
    )?;
    Ok(target
        .as_deref()
        .map(serde_json::from_str::<SourceReference>)
        .transpose()?
        .as_ref()
        == selection.map(|s| &s.reference))
}

impl Store {
    // Replay after a lost receipt even if the source has since changed. No new disclosure.
    pub(crate) fn selection_receipt(
        &self,
        thread: &str,
        request: &str,
        text: &str,
        ids: &[String],
        reference: &SourceReference,
    ) -> Result<Option<Admission>> {
        self.read(|conn| {
            let row = conn
                .query_row(
                    "SELECT cursor, body FROM turns JOIN events USING(thread_id,cursor)
                 WHERE thread_id=?1 AND request_id=?2",
                    params![thread, request],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            let Some((cursor, body)) = row else {
                return Ok(None);
            };
            Ok(Some(match serde_json::from_str::<EventBody>(&body)? {
                EventBody::UserMessage {
                    text: old,
                    attachments,
                    selection: Some(old_ref),
                    ..
                } if old == text
                    && old_ref.as_ref() == reference
                    && attachments.iter().map(|a| &a.id).eq(ids) =>
                {
                    Admission::Replay(cursor.try_into()?)
                }
                _ => Admission::Conflict,
            }))
        })
    }

    pub(crate) fn admit_selection(
        &self,
        thread: &str,
        request: &str,
        text: &str,
        ids: &[String],
        target: &FrozenSelection,
    ) -> Result<Admission> {
        self.write(|tx| admit_message(tx, thread, request, text, ids, false, None, Some(target), None))
    }

    pub(crate) fn turn_selection(&self, turn: &Turn) -> Result<Option<FrozenSelection>> {
        self.read(|conn| {
            let row = conn
                .query_row(
                    "SELECT json_extract(e.body,'$.selection'), s.projection, s.jpeg FROM events e
                 LEFT JOIN turn_selections s ON s.thread_id=e.thread_id AND
                    s.cursor=coalesce(json_extract(e.body,'$.regenerates'),e.cursor)
                 WHERE e.thread_id=?1 AND e.cursor=?2 AND json_type(e.body,'$.selection')='object'",
                    params![turn.thread_id, turn.cursor],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get(2)?)),
                )
                .optional()?;
            row.map(|(reference, projection, jpeg)| {
                Ok(FrozenSelection {
                    reference: serde_json::from_str(&reference)?,
                    data: serde_json::from_str(&projection)?,
                    jpeg,
                })
            })
            .transpose()
        })
    }
}
