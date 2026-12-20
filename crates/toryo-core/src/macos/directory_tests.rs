use super::MacosSeatbeltRunner;
use crate::*;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::Arc;

#[test]
fn offline_directory_job_is_bound_to_its_request_path_and_live_policy() -> anyhow::Result<()> {
    exercise_directory_job(false)
}

#[test]
fn offline_directory_job_dispatches_only_after_release() -> anyhow::Result<()> {
    exercise_directory_job(true)
}

#[test]
fn timed_work_directory_host_checks_identity_and_never_dispatches_expired_input() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("Synthetic Project");
    let other = temp.path().join("Other Project");
    fs::create_dir(&project)?;
    fs::create_dir(&other)?;
    let alias = temp.path().join("Selected Project");
    symlink(&project, &alias)?;
    let core = ToryoCore::with_runtime(
        temp.path().join("state"), Arc::new(CopyBackend),
        Arc::new(MacosSeatbeltRunner { unavailable: None, cargo: Default::default() }),
        Retention::default(), CodexAdapter::default(),
        ClaudeAdapter::new(temp.path().join("unused-fixture-agent")), false,
    )?;
    let owner = ActorId::from("owner");
    let Err(Error::WorkspaceApprovalRequired(id)) =
        core.open_directory_for_mode(&owner, &alias, false, None, Some(Mode::Writable), false)
    else { panic!("expected directory approval") };
    let policy = core.workspace_execution(&owner, &id, Mode::Writable)?.policy;
    core.approve_weak_isolation(&owner, &"fixture-review".into(), &id, &policy)?;
    core.reopen_directory(&owner, &id)?;
    let version = core.observe_workspace(&owner, &id)?;
    let input: AgentRequest = serde_json::from_value(serde_json::json!({
        "workspace":id, "snapshot":version.id, "adapter":"claude", "model":"ordinary",
        "instruction":"synthetic test", "permissions":{"mode":"Writable","allow_network":false},
        "start_before_ms":1,
    }))?;
    let submit = || core.submit_configured_agent(
        &owner, &"fixture-timed".into(), input.clone(), Default::default(), None,
        Some(TestSpec { argv: vec!["fixture-check".into()], timeout: 1234 }),
        None, None, None,
        Some(crate::agent::TimedDirectory { path: alias.to_str().unwrap().into(), parent: None }),
    );
    fs::remove_file(&alias)?;
    symlink(&other, &alias)?;
    assert_eq!(submit(), Err(Error::InvalidRoot));
    fs::remove_file(&alias)?;
    symlink(&project, &alias)?;
    let job = submit()?.accepted;
    assert_eq!(core.extend_agent_deadline(&owner, &"fixture-timed".into(), &job.id, 1, 300_001),
        Err(Error::RequestExpired));
    let mut runtime = core.inner.lock()?;
    assert_eq!(runtime.state.jobs[&job.id].agent.as_ref().unwrap().request.start_before_ms, Some(1));
    core.inner.dispatch(&mut runtime);
    assert_eq!(runtime.state.jobs[&job.id].result.as_ref().unwrap().end, JobEnd::ConditionsChanged);
    assert!(!runtime.active.contains_key(&job.id));
    Ok(())
}

#[test]
fn timed_work_directory_extension_is_durable_and_preserves_the_original_receipt() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("Synthetic Book Harness");
    fs::create_dir(&project)?;
    let open = || ToryoCore::with_runtime(
        temp.path().join("state"), Arc::new(CopyBackend),
        Arc::new(MacosSeatbeltRunner { unavailable: None, cargo: Default::default() }),
        Retention::default(), CodexAdapter::default(),
        ClaudeAdapter::new(temp.path().join("unused-fixture-agent")), false,
    );
    let core = open()?;
    let owner = ActorId::from("owner");
    let Err(Error::WorkspaceApprovalRequired(id)) =
        core.open_directory_for_mode(&owner, &project, false, None, Some(Mode::Writable), false)
    else { panic!("expected directory approval") };
    let policy = core.workspace_execution(&owner, &id, Mode::Writable)?.policy;
    core.approve_weak_isolation(&owner, &"fixture-approval".into(), &id, &policy)?;
    core.reopen_directory(&owner, &id)?;
    let version = core.observe_workspace(&owner, &id)?;
    let old = now().0 + 300_000;
    let new = old + 300_000;
    let request = RequestId::from("fixture-queued");
    let input: AgentRequest = serde_json::from_value(serde_json::json!({
        "workspace":id, "snapshot":version.id, "adapter":"claude", "model":"ordinary",
        "instruction":"synthetic test", "permissions":{"mode":"Writable","allow_network":false},
        "start_before_ms":old,
    }))?;
    let test = TestSpec { argv: vec!["fixture-check".into()], timeout: 1234 };
    let receipt = core.submit_configured_agent(
        &owner, &request, input.clone(), Default::default(), None, Some(test.clone()), None, None, None,
        Some(crate::agent::TimedDirectory { path: project.to_str().unwrap().into(), parent: None }),
    )?;
    let job = &receipt.accepted.id;
    assert!(core.extend_agent_deadline(&"other".into(), &request, job, old, new).is_err());
    assert!(core.extend_agent_deadline(&owner, &"fixture-approval".into(), job, old, new).is_err());
    assert!(core.extend_agent_deadline(&owner, &request, job, old + 1, new).is_err());
    assert!(core.extend_agent_deadline(&owner, &request, job, old, old).is_err());
    core.extend_agent_deadline(&owner, &request, job, old, new)?;
    drop(core);
    let core = open()?;
    core.extend_agent_deadline(&owner, &request, job, old, new)?;
    assert!(core.extend_agent_deadline(&owner, &request, job, old, old + 60_000).is_err());
    assert_eq!(core.reconcile_configured_submission(&owner, &request, input.clone(),
        Some((test, Default::default())), false)?, Some(receipt.clone()));
    let runtime = core.inner.lock()?;
    let saved = runtime.state.jobs[job].agent.as_ref().unwrap();
    assert_eq!(saved.request, input);
    assert!(!saved.start_expired_at(Time(old)));
    assert!(!saved.start_expired_at(Time(new - 1)));
    assert!(saved.start_expired_at(Time(new)));
    Ok(())
}

fn exercise_directory_job(dispatch: bool) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("fresh");
    let alias = temp.path().join("selected");
    fs::create_dir(&project)?;
    fs::write(project.join("source.txt"), "original")?;
    symlink(&project, &alias)?;
    let executable = temp.path().join("codex-fixture");
    fs::write(
        &executable,
        include_str!("../../tests/lifecycle/codex_fixture.py"),
    )?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    // Drive the dispatcher explicitly to inspect the hand-off without a socket.
    let open = |unavailable| {
        ToryoCore::with_runtime(
            temp.path().join("state"),
            Arc::new(CopyBackend),
            Arc::new(MacosSeatbeltRunner { unavailable, cargo: Default::default() }),
            Retention::default(),
            CodexAdapter::new(&executable),
            ClaudeAdapter::default(),
            false,
        )
    };
    let core = open(None)?;
    let owner = ActorId::from("owner");
    let Err(Error::WorkspaceApprovalRequired(id)) =
        core.open_directory_for_mode(&owner, &alias, false, None, Some(Mode::Writable), true)
    else {
        panic!("expected an unapproved directory");
    };
    let scope = DirectoryJobPolicy {
        request: "one".into(),
        path: alias.to_str().unwrap().into(),
        root: project.canonicalize()?.to_str().unwrap().into(),
        policy: core
            .workspace_execution(&owner, &id, Mode::Writable)?
            .policy,
    };
    assert!(matches!(
        core.observe_directory(&"other".into(), &id, Some(&scope)),
        Err(Error::Forbidden)
    ));
    let mut stale = scope.clone();
    stale.policy.controls.pop();
    assert!(matches!(
        core.observe_directory(&owner, &id, Some(&stale)),
        Err(Error::SandboxUnavailable)
    ));
    let (snapshot, _) = core.observe_directory(&owner, &id, Some(&scope))?;
    let input: AgentRequest = serde_json::from_value(serde_json::json!({
        "workspace":id, "snapshot":snapshot.id, "adapter":"codex", "model":"ordinary",
        "instruction":"local fixture", "permissions":{"mode":"Writable","allow_network":false}
    }))?;
    let submit = |request: &RequestId| {
        core.submit_configured_agent(
            &owner,
            request,
            input.clone(),
            Default::default(),
            None,
            None,
            None,
            None,
            Some(scope.clone()),
            None,
        )
    };
    assert_eq!(submit(&"other".into()), Err(Error::InvalidInput));
    fs::remove_file(&alias)?;
    symlink(temp.path(), &alias)?;
    assert_eq!(submit(&scope.request), Err(Error::InvalidRoot));
    fs::remove_file(&alias)?;
    symlink(&project, &alias)?;
    let accepted = submit(&scope.request)?;
    assert_eq!(submit(&scope.request)?, accepted);
    assert_eq!(
        core.get_workspace(&owner, &id)?.state,
        WorkspaceState::Closed
    );
    assert_eq!(
        core.start_directory_job(&owner, &accepted.accepted.id, &stale),
        Err(Error::RequestConflict)
    );
    if dispatch {
        // Even an already-open workspace cannot start a pending submission.
        core.open_job_directory(&owner, &id, Some(&scope))?;
        let mut runtime = core.inner.lock()?;
        core.inner.dispatch(&mut runtime);
        assert_eq!(
            runtime.state.jobs[&accepted.accepted.id].job.state,
            JobState::Queued
        );
    }
    core.start_directory_job(&owner, &accepted.accepted.id, &scope)?;
    assert_eq!(
        core.open_directory_for_mode(&owner, &alias, false, None, Some(Mode::Writable), true),
        Err(Error::WorkspaceApprovalRequired(id.clone())),
    );
    assert!(
        !core
            .workspace_execution(&owner, &id, Mode::Writable)?
            .approved
    );
    assert_eq!(
        core.submit_agent(&owner, &"ordinary".into(), input.clone()),
        Err(Error::SandboxUnavailable)
    );
    let entry = core.inner.lock()?.state.jobs[&accepted.accepted.id].clone();
    assert!(entry.agent.as_ref().unwrap().directory_ready);
    if dispatch {
        let mut runtime = core.inner.lock()?;
        core.inner.dispatch(&mut runtime);
        let job = &accepted.accepted.id;
        assert_eq!(runtime.state.jobs[job].job.state, JobState::Running);
        // Stop at dispatch, before the fixture agent would bind its MCP port.
        runtime.active[job].request(StopReason::Cancel);
        drop(runtime);
        core.shutdown()?;
        assert!(core.inner.lock()?.state.jobs[job]
            .agent
            .as_ref()
            .unwrap()
            .directory_job
            .is_none());
        assert!(
            !core
                .workspace_execution(&owner, &id, Mode::Writable)?
                .approved
        );
        return Ok(());
    }
    let stop = StopToken::default();
    let run = agent::AgentRun {
        inner: &core.inner,
        entry: &entry,
        stop: &stop,
        investigation: None,
        conversation: None,
    };
    let command = run.next(None)?.unwrap();
    assert_eq!(command.denied, None);
    assert_eq!(command.grant.permissions, input.permissions);
    drop(core);

    let core = open(Some("probe failed".into()))?;
    assert!(matches!(
        core.observe_directory(&owner, &id, Some(&scope)),
        Err(Error::SandboxUnavailableWithReason(_))
    ));
    drop(core);
    let core = open(None)?;
    assert!(
        !core.inner.lock()?.state.jobs[&accepted.accepted.id]
            .agent
            .as_ref()
            .unwrap()
            .directory_ready
    );
    let saved = core.inner.lock()?.state.jobs[&accepted.accepted.id]
        .agent
        .as_ref()
        .unwrap()
        .directory_job
        .clone();
    assert_eq!(saved.as_ref(), Some(&scope));
    core.revoke_execution_approvals(&owner, &id)?;
    assert_eq!(
        core.start_directory_job(&owner, &accepted.accepted.id, &scope),
        Err(Error::WorkspaceApprovalRequired(id.clone()))
    );
    assert_eq!(
        core.open_directory(&owner, &alias, false, None),
        Err(Error::WorkspaceApprovalRequired(id.clone()))
    );
    // Simulate the old on-disk representation of a revoked fixture grant.
    core.approve_weak_isolation(&owner, &"manual".into(), &id, &scope.policy)?;
    core.revoke_execution_approvals(&owner, &id)?;
    drop(core);
    let state = temp.path().join("state/state.json");
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&state)?)?;
    legacy["workspaces"][&id.0]
        .as_object_mut()
        .unwrap()
        .remove("review_required");
    fs::write(state, serde_json::to_vec(&legacy)?)?;
    let core = open(None)?;
    assert_eq!(
        core.observe_directory(&owner, &id, Some(&scope)),
        Err(Error::WorkspaceApprovalRequired(id))
    );
    Ok(())
}
