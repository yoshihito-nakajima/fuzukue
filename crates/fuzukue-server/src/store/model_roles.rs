use anyhow::Result;
use fuzukue_server_protocol::{AutoModelDecision, ConversationBackend, ConversationModelSelection, ModelRole};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::BTreeMap;

use super::{Store, model_backend, valid_model_id};

pub(super) fn init(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS role_models (
            scope TEXT NOT NULL,
            role TEXT NOT NULL,
            backend TEXT NOT NULL,
            model TEXT NOT NULL,
            effort TEXT,
            PRIMARY KEY (scope, role)
        );
        CREATE TABLE IF NOT EXISTS automatic_roles (
            scope TEXT NOT NULL,
            role TEXT NOT NULL,
            backend TEXT NOT NULL,
            PRIMARY KEY (scope, role)
        );
        CREATE TABLE IF NOT EXISTS last_auto_models (
            thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
            role TEXT NOT NULL,
            decision TEXT NOT NULL,
            PRIMARY KEY (thread_id, role)
        );",
    )?;
    // Keep the v25 tables intact. A write by an older server is a fixed
    // selection. Current writers restore the opt-in in the same transaction.
    for action in ["UPDATE", "DELETE"] {
        tx.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS clear_role_auto_{action} AFTER {action} ON role_models
             BEGIN DELETE FROM automatic_roles WHERE scope = OLD.scope AND role = OLD.role; END;
             CREATE TRIGGER IF NOT EXISTS clear_chat_auto_{action} AFTER {action} ON conversation_models
             BEGIN DELETE FROM automatic_roles WHERE scope = OLD.thread_id AND role = 'front'; END;"
        ))?;
    }
    Ok(())
}

pub(super) fn opt_in(
    tx: &Transaction<'_>,
    scope: &str,
    role: ModelRole,
    selection: Option<&ConversationModelSelection>,
) -> Result<()> {
    if let Some(choice) = selection.filter(|s| s.automatic) {
        let backend = choice
            .backend
            .ok_or_else(|| anyhow::anyhow!("Choose a backend for the model"))?;
        tx.execute(
            "INSERT INTO automatic_roles(scope, role, backend) VALUES (?1, ?2, ?3)",
            params![scope, role.as_str(), backend.as_str()],
        )?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn role_model(
        &self,
        thread: Option<&str>,
        role: ModelRole,
    ) -> Result<Option<ConversationModelSelection>> {
        if let Some(thread) = thread.filter(|_| role == ModelRole::Front) {
            return self.conversation_selection(thread);
        }
        self.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT backend, model, effort,
                        EXISTS(SELECT 1 FROM automatic_roles WHERE scope = ?1 AND role = ?2)
                     FROM role_models WHERE scope = ?1 AND role = ?2",
                    params![thread.unwrap_or_default(), role.as_str()],
                    |row| {
                        Ok(ConversationModelSelection {
                            automatic: row.get(3)?,
                            backend: model_backend(Some(&row.get::<_, String>(0)?)),
                            model: row.get(1)?,
                            effort: row.get(2)?,
                        })
                    },
                )
                .optional()?)
        })
    }

    pub(crate) fn set_role_model(
        &self,
        thread: Option<&str>,
        role: ModelRole,
        selection: Option<&ConversationModelSelection>,
    ) -> Result<()> {
        if let Some(thread) = thread.filter(|_| role == ModelRole::Front) {
            return self.write_conversation_selection(thread, selection, false);
        }
        self.write(|tx| {
            if let Some(thread) = thread {
                anyhow::ensure!(
                    tx.query_row("SELECT EXISTS(SELECT 1 FROM threads WHERE id = ?1)", [thread], |r| r
                        .get::<_, bool>(
                        0
                    ))?,
                    "Unknown conversation",
                );
            }
            let scope = thread.unwrap_or_default();
            if let Some(choice) = selection {
                let backend = choice
                    .backend
                    .ok_or_else(|| anyhow::anyhow!("Choose a backend for the model"))?;
                anyhow::ensure!(
                    valid_model_id(&choice.model) && choice.effort.as_deref().is_none_or(valid_model_id),
                    "Invalid model or effort"
                );
                tx.execute(
                    "INSERT INTO role_models(scope, role, backend, model, effort) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(scope, role) DO UPDATE SET backend = excluded.backend,
                         model = excluded.model, effort = excluded.effort",
                    params![scope, role.as_str(), backend.as_str(), choice.model, choice.effort],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM role_models WHERE scope = ?1 AND role = ?2",
                    params![scope, role.as_str()],
                )?;
            }
            opt_in(tx, scope, role, selection)
        })
    }

    pub(crate) fn automatic_backends(&self) -> Result<Vec<ConversationBackend>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT DISTINCT backend FROM automatic_roles")?;
            let names = stmt.query_map([], |row| row.get::<_, Option<String>>(0))?;
            Ok(names
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .filter_map(|name| model_backend(name.as_deref()))
                .collect())
        })
    }

    pub(crate) fn save_auto_model(
        &self,
        thread: &str,
        role: ModelRole,
        decision: &AutoModelDecision,
    ) -> Result<()> {
        let decision = serde_json::to_string(decision)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO last_auto_models(thread_id, role, decision) VALUES (?1, ?2, ?3)
                 ON CONFLICT(thread_id, role) DO UPDATE SET decision = excluded.decision
                 WHERE decision != excluded.decision",
                params![thread, role.as_str(), decision],
            )?;
            Ok(())
        })
    }

    pub(crate) fn last_auto_models(&self, thread: &str) -> Result<BTreeMap<ModelRole, AutoModelDecision>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT role, decision FROM last_auto_models WHERE thread_id = ?1")?;
            let mut rows = stmt.query([thread])?;
            let mut decisions = BTreeMap::new();
            while let Some(row) = rows.next()? {
                let name = row.get::<_, String>(0)?;
                if let Some(role) = ModelRole::ALL.into_iter().find(|role| role.as_str() == name) {
                    decisions.insert(role, serde_json::from_str(&row.get::<_, String>(1)?)?);
                }
            }
            Ok(decisions)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_model_writes_clear_opt_in_without_changing_the_v25_tables() -> Result<()> {
        let home = tempfile::tempdir()?;
        let path = home.path().join("roles.db");
        let store = Store::open(&path)?;
        let thread = store.create("test")?.id;
        let choice = ConversationModelSelection {
            automatic: true,
            backend: Some(ConversationBackend::Codex),
            model: "baseline".into(),
            effort: None,
        };
        for scope in [None, Some(thread.as_str())] {
            store.set_role_model(scope, ModelRole::Front, Some(&choice))?;
        }
        let reopened = Store::open(&path)?;
        assert_eq!(reopened.automatic_backends()?, vec![ConversationBackend::Codex]);
        reopened.write(|tx| {
            tx.execute("UPDATE role_models SET model = 'fixed'", [])?;
            tx.execute("UPDATE conversation_models SET model = 'fixed'", [])?;
            Ok(())
        })?;
        for scope in [None, Some(thread.as_str())] {
            let saved = reopened.role_model(scope, ModelRole::Front)?.unwrap();
            assert!(!saved.automatic);
            assert_eq!(saved.model, "fixed");
        }
        assert!(reopened.automatic_backends()?.is_empty());
        Ok(())
    }
}
