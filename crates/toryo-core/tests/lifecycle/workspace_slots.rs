use super::*;
use serde_json::json;
use toryo_core::local::{AgentCall, Request, Response};

fn directory(service: &ToryoCore, path: &Path) -> WorkspaceId {
    fs::create_dir(path).unwrap();
    fs::write(path.join("source.txt"), "original").unwrap();
    service.open_directory(&owner(), path, false, None).unwrap().id
}

#[tokio::test]
async fn workspace_slots_wire_requires_owner_and_scopes_directory_updates() {
    let dir = tempfile::tempdir().unwrap();
    let (service, _) = core(&dir.path().join("management"));
    let root = dir.path().join("project");
    repo(&root);
    let project = register(&service, &root, "register", 3);
    let path = dir.path().join("folder");
    let ws = directory(&service, &path);
    let other = ActorId::from("another-owner");
    let foreign = service.open_directory(&other, &path, false, None).unwrap().id;
    service.set_workspace_slots(&other, &foreign, NonZeroU32::new(2).unwrap()).unwrap();
    let session = CommandSession::new(service.clone(), owner());
    let call = json!({"op": "set_workspace_slots", "workspace": project, "slots": 0});
    assert!(serde_json::from_value::<Request>(call.clone()).is_err());
    assert!(serde_json::from_value::<Request>(json!({"op":"agent", "call":call})).is_err());
    for invalid in [json!(null), json!(-1), json!(4294967296_u64)] {
        let mut malformed = call.clone();
        malformed["slots"] = invalid;
        assert!(serde_json::from_value::<AgentCall>(malformed).is_err());
    }
    let request: Request = serde_json::from_value(json!({
        "op": "agent", "owner_key": "fixture", "call": call
    })).unwrap();
    let Request::Agent {
        call: AgentCall::SetWorkspaceSlots { workspace, include_directories, slots }, ..
    } = request else { panic!("expected an agent slot update") };
    assert_eq!(workspace.as_ref(), Some(&project));
    assert!(!include_directories);
    assert_eq!(slots, 0);
    session.set_workspace_slots(workspace, include_directories, slots).await.unwrap();
    assert_eq!(
        serde_json::to_value(Response::WorkspaceSlotsSet).unwrap(),
        json!({"type": "workspace_slots_set"})
    );
    assert_eq!(service.list_slots(&owner(), &project).unwrap().len(), 1);
    assert_eq!(service.get_workspace(&owner(), &project).unwrap().settings.slots.get(), 3);

    // A new directory entry for the same closed project inherits both settings.
    let matching = service.open_directory(&owner(), &root, false, None).unwrap();
    assert_ne!(matching.id, project);
    assert_eq!(matching.settings.slots.get(), 3);
    assert_eq!(service.list_slots(&owner(), &matching.id).unwrap().len(), 1);

    session.set_workspace_slots(None, true, 4).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &matching.id).unwrap().len(), 4);
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 4);
    assert_eq!(service.list_slots(&owner(), &project).unwrap().len(), 1);
    assert_eq!(service.list_slots(&other, &foreign).unwrap().len(), 2);
    assert_eq!(
        session.set_workspace_slots(Some(foreign.clone()), true, 0).await,
        Err(Error::Forbidden)
    );
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 4);
    session.set_workspace_slots(Some(project.clone()), true, 0).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 1);
    assert_eq!(service.list_slots(&other, &foreign).unwrap().len(), 2);
    session.set_workspace_slots(Some(project.clone()), false, 3).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &project).unwrap().len(), 3);
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 1);
}

#[tokio::test]
async fn workspace_large_fixed_limit_is_preserved_without_proportional_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let (service, _) = core(&dir.path().join("management"));
    let ws = directory(&service, &dir.path().join("folder"));
    let session = CommandSession::new(service.clone(), owner());
    session.set_workspace_slots(Some(ws.clone()), false, u32::MAX).await.unwrap();
    assert_eq!(service.get_workspace(&owner(), &ws).unwrap().settings.slots.get(), u32::MAX);
    assert!(service.list_slots(&owner(), &ws).unwrap().len() <= 1024);
    session.set_workspace_slots(Some(ws.clone()), false, 12).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 12);
}

#[tokio::test]
async fn workspace_unlimited_starts_ten_gated_jobs_then_shrinks_without_preemption() {
    let dir = tempfile::tempdir().unwrap();
    let (service, events) = core(&dir.path().join("management"));
    let ws = directory(&service, &dir.path().join("folder"));
    let session = CommandSession::new(service.clone(), owner());
    session.set_workspace_slots(Some(ws.clone()), false, 2).await.unwrap();
    let version = service.observe_workspace(&owner(), &ws).unwrap();
    let queue = |name: &str| submit(&service, &ws, &version, name, Mode::ReadOnly, Placement::Auto);
    let jobs: Vec<_> = (0..10).map(|i| queue(&format!("job-{i}"))).collect();
    let mut gates: Vec<_> = (0..2).map(|_| events.recv_timeout(WAIT).unwrap()).collect();
    let original = service.list_slots(&owner(), &ws).unwrap();
    for job in &jobs[2..] {
        assert_eq!(service.get_job(&owner(), job).unwrap().state, JobState::Queued);
    }

    // Every runner must reach its own gate before any runner is allowed to exit.
    session.set_workspace_slots(Some(ws.clone()), false, 0).await.unwrap();
    gates.extend((2..10).map(|_| events.recv_timeout(WAIT).unwrap()));
    let leases = service.list_slots(&owner(), &ws).unwrap();
    assert_eq!(&leases[..2], original.as_slice());
    assert_eq!(leases.len(), jobs.len());
    let mut ids = std::collections::BTreeSet::new();
    for gate in &gates {
        assert!(jobs.contains(&gate.job));
        let job = service.get_job(&owner(), &gate.job).unwrap();
        assert_eq!(job.state, JobState::Running);
        let reference = job.slot.unwrap();
        assert!(leases.iter().any(|s| s.reference == reference && s.state == SlotState::Leased));
        assert!(ids.insert(reference.id));
    }

    // Restoring the same positive number must disable unlimited dispatch.
    session.set_workspace_slots(Some(ws.clone()), false, 2).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &ws).unwrap(), leases);
    assert!(gates.iter().all(|gate| gate.stop.reason().is_none()));
    let waiting = queue("next");
    while gates.len() > 1 {
        let gate = gates.pop().unwrap();
        assert_eq!(service.get_job(&owner(), &waiting).unwrap().state, JobState::Queued);
        gate.finish.send(RunOutcome::Exit(0)).unwrap();
        assert_eq!(result(&service, &gate.job).end, JobEnd::Exit(0));
    }
    let next = events.recv_timeout(WAIT).unwrap();
    assert_eq!(next.job, waiting);
    gates.push(next);
    for gate in gates {
        gate.finish.send(RunOutcome::Exit(0)).unwrap();
        assert_eq!(result(&service, &gate.job).end, JobEnd::Exit(0));
    }
    let idle = service.list_slots(&owner(), &ws).unwrap();
    assert_eq!(idle.len(), 2);
    assert!(idle.iter().all(|slot| slot.state == SlotState::Idle));
}

#[tokio::test]
async fn workspace_directory_mode_survives_restart_and_reclaims_finished_leases() {
    let dir = tempfile::tempdir().unwrap();
    let management = dir.path().join("management");
    let ws = {
        let (service, _) = core(&management);
        let ws = directory(&service, &dir.path().join("folder"));
        CommandSession::new(service, owner()).set_workspace_slots(None, true, 0).await.unwrap();
        ws
    };
    let (service, events) = core(&management);
    open(&service, &ws, "reopen");
    let version = service.observe_workspace(&owner(), &ws).unwrap();
    let initial = service.list_slots(&owner(), &ws).unwrap();
    assert_eq!(initial.len(), 1);
    let placement = Placement::Slot(initial[0].reference.clone());
    let first = submit(&service, &ws, &version, "first", Mode::ReadOnly, placement.clone());
    let running = events.recv_timeout(WAIT).unwrap();
    assert_eq!(running.job, first);
    assert_eq!(
        service.submit_command(&owner(), &"busy".into(), &ws, &version.id, command(Mode::ReadOnly, placement)),
        Err(Error::SlotBusy)
    );

    // Each fresh lease must be distinct from every retired generation.
    let mut retired = Vec::new();
    for (name, outcome, end) in [
        ("cancel", RunOutcome::Stopped { started: true }, JobEnd::Cancelled),
        ("fail", RunOutcome::StartFailed, JobEnd::StartFailed),
        ("finish", RunOutcome::Exit(0), JobEnd::Exit(0)),
    ] {
        let id = submit(&service, &ws, &version, name, Mode::ReadOnly, Placement::Auto);
        let extra = events.recv_timeout(WAIT).unwrap();
        assert_eq!(extra.job, id);
        let lease = service.get_job(&owner(), &id).unwrap().slot.unwrap();
        assert!(!retired.contains(&lease));
        retired.push(lease.clone());
        assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 2);
        if end == JobEnd::Cancelled {
            service.cancel_job(&owner(), &"stop".into(), &id).unwrap();
            assert_eq!(extra.stop.reason(), Some(StopReason::Cancel));
            assert_eq!(running.stop.reason(), None);
        }
        extra.finish.send(outcome).unwrap();
        assert_eq!(result(&service, &id).end, end);
        let slots = service.list_slots(&owner(), &ws).unwrap();
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].reference, initial[0].reference);
        assert_eq!(
            service.submit_command(&owner(), &"stale".into(), &ws, &version.id,
                command(Mode::ReadOnly, Placement::Slot(lease))),
            Err(Error::StaleSlot)
        );
    }
    running.finish.send(RunOutcome::Exit(0)).unwrap();
    assert_eq!(result(&service, &first).end, JobEnd::Exit(0));
    let idle = service.list_slots(&owner(), &ws).unwrap();
    assert_eq!(idle.len(), 1);
    assert_eq!(idle[0].state, SlotState::Idle);
    assert_eq!(idle[0].reference.generation, initial[0].reference.generation + 1);

    service.set_workspace_slots(&owner(), &ws, NonZeroU32::MIN).unwrap();
    drop(service);
    let (service, events) = core(&management);
    open(&service, &ws, "fixed");
    let a = submit(&service, &ws, &version, "a", Mode::ReadOnly, Placement::Auto);
    let gate = events.recv_timeout(WAIT).unwrap();
    let b = submit(&service, &ws, &version, "b", Mode::ReadOnly, Placement::Auto);
    // Cancellation dispatches synchronously. The first lease is still in use.
    service.cancel_job(&owner(), &"cancel-a".into(), &a).unwrap();
    assert_eq!(service.get_job(&owner(), &b).unwrap().state, JobState::Queued);
    service.cancel_job(&owner(), &"cancel-b".into(), &b).unwrap();
    assert_eq!(result(&service, &b).end, JobEnd::Cancelled);
    gate.finish.send(RunOutcome::Stopped { started: true }).unwrap();
    assert_eq!(result(&service, &a).end, JobEnd::Cancelled);
}

#[tokio::test]
async fn workspace_unlimited_skips_blocked_builds_and_keeps_cleaning_leases() {
    let dir = tempfile::tempdir().unwrap();
    let management = dir.path().join("management");
    fs::create_dir(&management).unwrap();
    fs::write(management.join("build-copies.toml"), "max_parallel_builds = 1\n").unwrap();
    let (backend, cleaning, resume) = staging_backend();
    let (service, events) = with_backend(&management, backend, Retention::default());
    let ws = directory(&service, &dir.path().join("folder"));
    let session = CommandSession::new(service.clone(), owner());
    session.set_workspace_slots(Some(ws.clone()), false, 0).await.unwrap();
    let v = service.observe_workspace(&owner(), &ws).unwrap();
    let first = submit(&service, &ws, &v, "build", Mode::ReadOnly, Placement::SharedBuild);
    let build = events.recv_timeout(WAIT).unwrap();
    let blocked = submit(&service, &ws, &v, "blocked", Mode::ReadOnly, Placement::SharedBuild);
    let log = job_dir(&management, &blocked).join("build-wait.log");
    until(|| log.exists().then_some(()));
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 1);
    let auto = submit(&service, &ws, &v, "auto", Mode::ReadOnly, Placement::Auto);
    let gate = events.recv_timeout(WAIT).unwrap();
    assert_eq!(gate.job, auto);
    assert_eq!(service.get_job(&owner(), &blocked).unwrap().state, JobState::Queued);
    assert_eq!(service.get_job(&owner(), &blocked).unwrap().slot, None);
    gate.finish.send(RunOutcome::Exit(0)).unwrap();
    cleaning.recv_timeout(WAIT).unwrap();
    let slots = service.list_slots(&owner(), &ws).unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[1].state, SlotState::Cleaning);
    session.set_workspace_slots(Some(ws.clone()), false, 1).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &ws).unwrap(), slots);
    resume.send(()).unwrap();
    assert_eq!(result(&service, &auto).end, JobEnd::Exit(0));
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 1);
    build.finish.send(RunOutcome::Exit(0)).unwrap();
    cleaning.recv_timeout(WAIT).unwrap();
    resume.send(()).unwrap();
    assert_eq!(result(&service, &first).end, JobEnd::Exit(0));
    let next = events.recv_timeout(WAIT).unwrap();
    assert_eq!(next.job, blocked);
    next.finish.send(RunOutcome::Exit(0)).unwrap();
    cleaning.recv_timeout(WAIT).unwrap();
    resume.send(()).unwrap();
    assert_eq!(result(&service, &blocked).end, JobEnd::Exit(0));
}

#[tokio::test]
async fn workspace_unlimited_keeps_quarantine_until_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let management = dir.path().join("management");
    let (service, events) = core(&management);
    let ws = directory(&service, &dir.path().join("folder"));
    let session = CommandSession::new(service.clone(), owner());
    session.set_workspace_slots(Some(ws.clone()), false, 0).await.unwrap();
    let v = service.observe_workspace(&owner(), &ws).unwrap();
    let first = submit(&service, &ws, &v, "first", Mode::ReadOnly, Placement::Auto);
    let running = events.recv_timeout(WAIT).unwrap();
    let unknown = submit(&service, &ws, &v, "unknown", Mode::ReadOnly, Placement::Auto);
    let extra = events.recv_timeout(WAIT).unwrap();
    let lease = service.get_job(&owner(), &unknown).unwrap().slot.unwrap();
    extra.finish.send(RunOutcome::Unknown { started: true }).unwrap();
    assert_eq!(result(&service, &unknown).end, JobEnd::Unknown);
    session.set_workspace_slots(Some(ws.clone()), false, 1).await.unwrap();
    session.set_workspace_slots(Some(ws.clone()), false, 0).await.unwrap();
    assert_eq!(service.list_slots(&owner(), &ws).unwrap().len(), 2);
    running.finish.send(RunOutcome::Exit(0)).unwrap();
    assert_eq!(result(&service, &first).end, JobEnd::Exit(0));
    let slots = service.list_slots(&owner(), &ws).unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].reference, lease);
    assert_eq!(slots[0].state, SlotState::Quarantined);
    assert_eq!(service.get_workspace(&owner(), &ws).unwrap().state, WorkspaceState::RecoveryRequired);
    drop(session);
    drop(service);

    let (recovered, _) = recovering_core(&management, CopyBackend);
    let slots = recovered.list_slots(&owner(), &ws).unwrap();
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].state, SlotState::Idle);
    assert_eq!(slots[0].reference.id, lease.id);
    assert_eq!(slots[0].reference.generation, lease.generation + 1);
    assert_eq!(recovered.get_workspace(&owner(), &ws).unwrap().state, WorkspaceState::Closed);
}
