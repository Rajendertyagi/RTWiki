use super::types::ResolveCloseStatus;
use super::*;
use crate::core::shutdown_intent::{
  LifecycleCause, ShutdownAction, ShutdownIntent, ShutdownRequestResult,
};
use crate::desktop::settings::CloseBehavior;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

type PersistGate = Arc<Mutex<Option<(Arc<Notify>, Arc<Notify>)>>>;
type HookSlot = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;
type DialogCallback = Box<dyn FnOnce(bool) + Send + 'static>;
type DialogQueue = Arc<Mutex<Vec<(u64, DialogCallback)>>>;

#[derive(Clone)]
struct MockHost {
  intent: Arc<ShutdownIntent>,
  behavior: Arc<Mutex<CloseBehavior>>,
  owned_running: Arc<AtomicBool>,
  emit_ok: Arc<AtomicBool>,
  emit_count: Arc<AtomicUsize>,
  show_count: Arc<AtomicUsize>,
  hide_count: Arc<AtomicUsize>,
  window_revealed: Arc<AtomicBool>,
  show_result: Arc<Mutex<Result<(), String>>>,
  hide_result: Arc<Mutex<Result<(), String>>>,
  hide_panic: Arc<AtomicBool>,
  show_panic: Arc<AtomicBool>,
  quit_panic: Arc<AtomicBool>,
  emit_panic: Arc<AtomicBool>,
  shutdown_snapshot_panic: Arc<AtomicBool>,
  persist_result: Arc<Mutex<Result<(), String>>>,
  persisted_behaviors: Arc<Mutex<Vec<CloseBehavior>>>,
  persist_gate: PersistGate,

  on_hide_hook: HookSlot,
  on_quit_hook: HookSlot,
  on_stop_server_hook: HookSlot,
  on_shutdown_snapshot_hook: HookSlot,
  after_shutdown_snapshot_hook: HookSlot,
  unresponsive_dialogs: DialogQueue,
}

impl MockHost {
  fn new(behavior: CloseBehavior) -> Self {
    Self {
      intent: Arc::new(ShutdownIntent::new()),
      behavior: Arc::new(Mutex::new(behavior)),
      owned_running: Arc::new(AtomicBool::new(true)),
      emit_ok: Arc::new(AtomicBool::new(true)),
      emit_count: Arc::new(AtomicUsize::new(0)),
      show_count: Arc::new(AtomicUsize::new(0)),
      hide_count: Arc::new(AtomicUsize::new(0)),
      window_revealed: Arc::new(AtomicBool::new(false)),
      show_result: Arc::new(Mutex::new(Ok(()))),
      hide_result: Arc::new(Mutex::new(Ok(()))),
      hide_panic: Arc::new(AtomicBool::new(false)),
      show_panic: Arc::new(AtomicBool::new(false)),
      quit_panic: Arc::new(AtomicBool::new(false)),
      emit_panic: Arc::new(AtomicBool::new(false)),
      shutdown_snapshot_panic: Arc::new(AtomicBool::new(false)),
      persist_result: Arc::new(Mutex::new(Ok(()))),
      persisted_behaviors: Arc::new(Mutex::new(Vec::new())),
      persist_gate: Arc::new(Mutex::new(None)),

      on_hide_hook: Arc::new(Mutex::new(None)),
      on_quit_hook: Arc::new(Mutex::new(None)),
      on_stop_server_hook: Arc::new(Mutex::new(None)),
      on_shutdown_snapshot_hook: Arc::new(Mutex::new(None)),
      after_shutdown_snapshot_hook: Arc::new(Mutex::new(None)),
      unresponsive_dialogs: Arc::new(Mutex::new(Vec::new())),
    }
  }
}

impl CloseHost for MockHost {
  fn shutdown_snapshot(&self) -> ShutdownIntentSnapshot {
    if self.shutdown_snapshot_panic.load(Ordering::Acquire) {
      panic!("simulated shutdown_snapshot panic");
    }
    let pre_hook = self.on_shutdown_snapshot_hook.lock().unwrap().clone();
    if let Some(hook) = pre_hook {
      hook();
    }
    let snap = self.intent.snapshot();
    let post_hook = self.after_shutdown_snapshot_hook.lock().unwrap().clone();
    if let Some(hook) = post_hook {
      hook();
    }
    snap
  }

  fn close_behavior(&self) -> CloseBehavior {
    *self.behavior.lock().unwrap()
  }

  fn is_owned_running_backend(&self) -> bool {
    self.owned_running.load(Ordering::Acquire)
  }

  fn emit_close_request(&self) -> bool {
    if self.emit_panic.load(Ordering::Acquire) {
      panic!("simulated emit_close_request panic");
    }
    self.emit_count.fetch_add(1, Ordering::AcqRel);
    self.emit_ok.load(Ordering::Acquire)
  }

  fn show_main(&self) -> Result<(), String> {
    if self.show_panic.load(Ordering::Acquire) {
      panic!("simulated show_main panic");
    }
    self.show_count.fetch_add(1, Ordering::AcqRel);
    self.show_result.lock().unwrap().clone()
  }

  fn hide_main(&self) -> Result<(), String> {
    if self.hide_panic.load(Ordering::Acquire) {
      panic!("simulated hide_main panic");
    }
    let hide_hook = self.on_hide_hook.lock().unwrap().clone();
    if let Some(hook) = hide_hook {
      hook();
    }
    self.hide_count.fetch_add(1, Ordering::AcqRel);
    self.hide_result.lock().unwrap().clone()
  }

  fn mark_window_revealed(&self) {
    self.window_revealed.store(true, Ordering::Release);
  }

  fn quit_with_result(&self) -> ShutdownRequestResult {
    if self.quit_panic.load(Ordering::Acquire) {
      panic!("simulated quit_with_result panic");
    }
    let quit_hook = self.on_quit_hook.lock().unwrap().clone();
    if let Some(hook) = quit_hook {
      hook();
    }
    self
      .intent
      .request_with_cause_result(ShutdownAction::Quit, LifecycleCause::Exit)
  }
  fn stop_server_with_result(&self) -> ShutdownRequestResult {
    let res = self
      .intent
      .request_with_cause_result(ShutdownAction::StopServer, LifecycleCause::UserStop);
    let stop_hook = self.on_stop_server_hook.lock().unwrap().clone();
    if let Some(hook) = stop_hook {
      hook();
    }
    res
  }

  fn persist_close_behavior(
    &self,
    behavior: CloseBehavior,
  ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
    let host = self.clone();
    Box::pin(async move {
      let gate = host.persist_gate.lock().unwrap().clone();
      if let Some((entered, release)) = gate {
        entered.notify_one();
        release.notified().await;
      }
      let res = host.persist_result.lock().unwrap().clone();
      if res.is_ok() {
        host.persisted_behaviors.lock().unwrap().push(behavior);
        *host.behavior.lock().unwrap() = behavior;
      }
      res
    })
  }

  fn show_unresponsive_dialog(
    &self,
    request_id: u64,
    on_result: Box<dyn FnOnce(bool) + Send + 'static>,
  ) {
    self
      .unresponsive_dialogs
      .lock()
      .unwrap()
      .push((request_id, on_result));
  }
}

#[test]
fn single_source_projection_and_monotonic_activity_stamp() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);

  let s1 = mgr.get_state_with_host(&host);
  let t1 = mgr.last_frontend_activity_ms();
  assert!(s1.pending.is_none());
  assert!(!s1.resolving);
  assert_eq!(s1.shutdown_action, None);
  assert_eq!(s1.shutdown_sequence, 0);

  host.intent.request(ShutdownAction::StopServer);
  let s2 = mgr.get_state_with_host(&host);
  let t2 = mgr.last_frontend_activity_ms();
  assert!(t2 >= t1);
  assert_eq!(s2.snapshot_version, s1.snapshot_version);
  assert_eq!(s2.shutdown_action, Some(ShutdownAction::StopServer));
  assert_eq!(s2.shutdown_sequence, 1);
}

#[tokio::test]
async fn shutdown_escalation_stop_server_to_quit_and_show_during_stop_server() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Quit);

  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p = mgr.get_state_with_host(&host).pending.unwrap();
  assert_eq!(p.effective_action, CloseEffectiveAction::Quit);

  // StopServer becomes active before Quit resolves: Quit MUST still escalate.
  host.intent.request(ShutdownAction::StopServer);
  let out = mgr
    .resolve_with_host(
      host.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Quit,
      None,
    )
    .await
    .unwrap();
  assert_eq!(out.status, ResolveCloseStatus::Accepted);
  assert_eq!(out.snapshot.shutdown_action, Some(ShutdownAction::Quit));
  assert_eq!(
    out.snapshot.last_resolution.unwrap().status,
    CloseResolutionStatus::Accepted
  );

  // StopServer -> Restart preserved; tray open still reveals during StopServer.
  let mgr2 = Arc::new(CloseRequestManager::new());
  let host2 = MockHost::new(CloseBehavior::Ask);
  host2.intent.request(ShutdownAction::StopServer);
  let show_outcome = mgr2.request_show_main_with_host(&host2).unwrap();
  assert_eq!(show_outcome, WindowOpOutcome::Completed);
  assert!(host2.window_revealed.load(Ordering::Acquire));
  host2.intent.request(ShutdownAction::Restart);
  assert_eq!(host2.intent.action(), Some(ShutdownAction::Restart));
}

#[tokio::test]
async fn post_stop_server_followup_quit_and_ask_escalate_natively() {
  for behavior in [CloseBehavior::Quit, CloseBehavior::Ask] {
    let mgr = Arc::new(CloseRequestManager::new());
    let host = MockHost::new(behavior);
    let snap = mgr.begin_stop_server_with_host(&host).unwrap();
    let p = snap.pending.unwrap();

    // Inject WindowClose during Phase 2c of StopServer.
    let mgr_hook = Arc::clone(&mgr);
    let host_hook = host.clone();
    *host.on_stop_server_hook.lock().unwrap() = Some(Arc::new(move || {
      mgr_hook.trigger_native_with_host(&host_hook, CloseTriggerSource::WindowClose);
    }));

    let out = mgr
      .resolve_with_host(
        host.clone(),
        p.request_id,
        p.revision,
        CloseResolveAction::StopServer,
        None,
      )
      .await
      .unwrap();
    assert_eq!(out.status, ResolveCloseStatus::Accepted);
    assert!(out.snapshot.pending.is_none());
    assert_eq!(out.snapshot.shutdown_action, Some(ShutdownAction::Quit));
  }
}

#[tokio::test]
async fn deferred_minimize_followup_records_outcome_only_after_hide_main() {
  // 1) Successful deferred hide_main -> Accepted only after execution.
  {
    let mgr = Arc::new(CloseRequestManager::new());
    let host = MockHost::new(CloseBehavior::Minimize);
    let snap = mgr.begin_stop_server_with_host(&host).unwrap();
    let p = snap.pending.unwrap();

    let saw_not_accepted_before_hide = Arc::new(AtomicBool::new(false));
    let mgr_stop = Arc::clone(&mgr);
    let host_stop = host.clone();
    *host.on_stop_server_hook.lock().unwrap() = Some(Arc::new(move || {
      mgr_stop.trigger_native_with_host(&host_stop, CloseTriggerSource::WindowClose);
    }));
    let mgr_hide = Arc::clone(&mgr);
    let host_hide = host.clone();
    let flag = Arc::clone(&saw_not_accepted_before_hide);
    *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
      let lr = mgr_hide
        .snapshot_with_shutdown(host_hide.shutdown_snapshot())
        .last_resolution;
      // Before hide_main returns, lastResolution must still be StopServer (not Minimize Accepted).
      if lr.is_some_and(|r| r.action == CloseResolveAction::StopServer) {
        flag.store(true, Ordering::Release);
      }
    }));

    let out = mgr
      .resolve_with_host(
        host.clone(),
        p.request_id,
        p.revision,
        CloseResolveAction::StopServer,
        None,
      )
      .await
      .unwrap();
    assert!(saw_not_accepted_before_hide.load(Ordering::Acquire));
    assert_eq!(host.hide_count.load(Ordering::Acquire), 1);
    assert!(out.snapshot.pending.is_none());
    let lr = out.snapshot.last_resolution.unwrap();
    assert_eq!(lr.action, CloseResolveAction::Minimize);
    assert_eq!(lr.status, CloseResolutionStatus::Accepted);
  }

  // 2) Failed deferred hide_main -> Failed (never Accepted).
  {
    let mgr = Arc::new(CloseRequestManager::new());
    let host = MockHost::new(CloseBehavior::Minimize);
    *host.hide_result.lock().unwrap() = Err("hide failed".to_string());
    let snap = mgr.begin_stop_server_with_host(&host).unwrap();
    let p = snap.pending.unwrap();

    let mgr_stop = Arc::clone(&mgr);
    let host_stop = host.clone();
    *host.on_stop_server_hook.lock().unwrap() = Some(Arc::new(move || {
      mgr_stop.trigger_native_with_host(&host_stop, CloseTriggerSource::WindowClose);
    }));

    let out = mgr
      .resolve_with_host(
        host.clone(),
        p.request_id,
        p.revision,
        CloseResolveAction::StopServer,
        None,
      )
      .await
      .unwrap();
    assert!(out.snapshot.pending.is_none());
    let lr = out.snapshot.last_resolution.unwrap();
    assert_eq!(lr.action, CloseResolveAction::Minimize);
    assert_eq!(lr.status, CloseResolutionStatus::Failed);
  }

  // 3) Deferred Minimize overridden by request_show_main -> Superseded.
  {
    let mgr = Arc::new(CloseRequestManager::new());
    let host = MockHost::new(CloseBehavior::Minimize);
    let snap = mgr.begin_stop_server_with_host(&host).unwrap();
    let p = snap.pending.unwrap();

    let mgr_stop = Arc::clone(&mgr);
    let host_stop = host.clone();
    *host.on_stop_server_hook.lock().unwrap() = Some(Arc::new(move || {
      mgr_stop.trigger_native_with_host(&host_stop, CloseTriggerSource::WindowClose);
      let outcome = mgr_stop.request_show_main_with_host(&host_stop).unwrap();
      assert_eq!(outcome, WindowOpOutcome::Queued);
    }));

    let out = mgr
      .resolve_with_host(
        host.clone(),
        p.request_id,
        p.revision,
        CloseResolveAction::StopServer,
        None,
      )
      .await
      .unwrap();
    assert_eq!(host.hide_count.load(Ordering::Acquire), 0);
    assert_eq!(host.show_count.load(Ordering::Acquire), 1);
    let lr = out.snapshot.last_resolution.unwrap();
    assert_eq!(lr.action, CloseResolveAction::Minimize);
    assert_eq!(lr.status, CloseResolutionStatus::Superseded);
  }
}

#[tokio::test]
async fn d2_late_unclaimed_resolve_rejected_after_cancel_and_busy_during_phase2() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p = mgr.get_state_with_host(&host).pending.unwrap();

  let cancel = mgr
    .resolve_with_host(
      host.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Cancel,
      None,
    )
    .await
    .unwrap();
  assert_eq!(cancel.status, ResolveCloseStatus::Accepted);
  assert!(cancel.snapshot.pending.is_none());

  let late = mgr
    .resolve_with_host(
      host.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Quit,
      None,
    )
    .await
    .unwrap();
  assert_eq!(late.status, ResolveCloseStatus::Ignored);
  assert_eq!(host.intent.action(), None);

  // Cancel while another resolve is in Phase 2a returns Busy.
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p2 = mgr.get_state_with_host(&host).pending.unwrap();
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  *host.persist_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));

  let rx = mgr
    .start_resolve_with_host(
      host.clone(),
      p2.request_id,
      p2.revision,
      CloseResolveAction::Minimize,
      Some(true),
    )
    .unwrap();
  entered.notified().await;

  let busy = mgr
    .resolve_with_host(
      host.clone(),
      p2.request_id,
      p2.revision,
      CloseResolveAction::Cancel,
      None,
    )
    .await
    .unwrap();
  assert_eq!(busy.status, ResolveCloseStatus::Busy);
  release.notify_one();
  let done = rx.await.unwrap().unwrap();
  assert_eq!(done.status, ResolveCloseStatus::Accepted);
}

#[test]
fn d5_external_shutdown_emits_and_clears_pending_without_clearing_resolving() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  host.owned_running.store(false, Ordering::Release); // Borrowed mode
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let emits_before = host.emit_count.load(Ordering::Acquire);

  host.intent.request(ShutdownAction::Quit);
  mgr.on_external_shutdown_with_host(&host);

  let snap = mgr.get_state_with_host(&host);
  assert!(snap.pending.is_none());
  assert_eq!(snap.shutdown_action, Some(ShutdownAction::Quit));
  assert!(host.emit_count.load(Ordering::Acquire) > emits_before);
}

#[tokio::test]
async fn d6_e1_window_op_outcomes_reveal_latch_and_hide_failure_recovery() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);

  // Failed show_main must not latch window_revealed; retry succeeds.
  *host.show_result.lock().unwrap() = Err("not ready".to_string());
  assert!(mgr.request_show_main_with_host(&host).is_err());
  assert!(!host.window_revealed.load(Ordering::Acquire));
  *host.show_result.lock().unwrap() = Ok(());
  assert_eq!(
    mgr.request_show_main_with_host(&host).unwrap(),
    WindowOpOutcome::Completed
  );
  assert!(host.window_revealed.load(Ordering::Acquire));

  // While resolving == true, request_show_main returns Queued without latching immediately.

  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p = mgr.get_state_with_host(&host).pending.unwrap();
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  *host.persist_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
  let rx = mgr
    .start_resolve_with_host(
      host.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Minimize,
      Some(true),
    )
    .unwrap();
  entered.notified().await;

  host.window_revealed.store(false, Ordering::Release);
  let queued = mgr.request_show_main_with_host(&host).unwrap();
  assert_eq!(queued, WindowOpOutcome::Queued);
  assert!(!host.window_revealed.load(Ordering::Acquire));
  release.notify_one();
  let _ = rx.await.unwrap().unwrap();
  assert!(host.window_revealed.load(Ordering::Acquire));

  // Failed hide_main in Phase 2c restores pending with revision + 1 and returns Err.
  *host.persist_gate.lock().unwrap() = None;
  *host.hide_result.lock().unwrap() = Err("os hide error".to_string());
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p2 = mgr.get_state_with_host(&host).pending.unwrap();
  let err = mgr
    .resolve_with_host(
      host.clone(),
      p2.request_id,
      p2.revision,
      CloseResolveAction::Minimize,
      None,
    )
    .await
    .unwrap_err();
  assert!(err.contains("os hide error"));
  let after = mgr.get_state_with_host(&host);
  assert_eq!(
    after.last_resolution.unwrap().status,
    CloseResolutionStatus::Failed
  );
  let restored = after.pending.unwrap();
  assert_eq!(restored.request_id, p2.request_id);
  assert_eq!(restored.revision, p2.revision + 1);
}

#[tokio::test]
async fn remember_choice_scope_borrowed_guard_and_phase2a_stale_upgrade() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);

  // Borrowed server rejects StopServer and rememberChoice.
  host.owned_running.store(false, Ordering::Release);
  assert!(mgr.begin_stop_server_with_host(&host).is_err());
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p = mgr.get_state_with_host(&host).pending.unwrap();
  let err = mgr
    .resolve_with_host(
      host.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Minimize,
      Some(true),
    )
    .await
    .unwrap_err();
  assert!(err.contains("server started elsewhere"));

  // TrayQuit + rememberChoice is rejected by scope guard.
  host.owned_running.store(true, Ordering::Release);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::TrayQuit);
  let p_tray = mgr.get_state_with_host(&host).pending.unwrap();
  assert!(mgr
    .resolve_with_host(
      host.clone(),
      p_tray.request_id,
      p_tray.revision,
      CloseResolveAction::Quit,
      Some(true),
    )
    .await
    .is_err());

  // Higher-priority trigger during Phase 2a yields Stale while preference stays persisted.
  let mgr2 = Arc::new(CloseRequestManager::new());
  let host2 = MockHost::new(CloseBehavior::Ask);
  mgr2.trigger_native_with_host(&host2, CloseTriggerSource::WindowClose);
  let p2 = mgr2.get_state_with_host(&host2).pending.unwrap();
  let entered = Arc::new(Notify::new());
  let release = Arc::new(Notify::new());
  *host2.persist_gate.lock().unwrap() = Some((Arc::clone(&entered), Arc::clone(&release)));
  let rx = mgr2
    .start_resolve_with_host(
      host2.clone(),
      p2.request_id,
      p2.revision,
      CloseResolveAction::Minimize,
      Some(true),
    )
    .unwrap();
  entered.notified().await;
  mgr2.trigger_native_with_host(&host2, CloseTriggerSource::TrayQuit);
  release.notify_one();
  let out = rx.await.unwrap().unwrap();
  assert_eq!(out.status, ResolveCloseStatus::Stale);
  assert_eq!(
    *host2.persisted_behaviors.lock().unwrap(),
    vec![CloseBehavior::Minimize]
  );
  assert_eq!(
    out.snapshot.pending.unwrap().effective_action,
    CloseEffectiveAction::Quit
  );
}

#[tokio::test]
async fn unresponsive_dialog_wait_and_quit_and_panic_unwind_recovery() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  mgr.set_pending_since_for_test(Some(Instant::now() - Duration::from_secs(5)));
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);

  let (req_id, cb) = host.unresponsive_dialogs.lock().unwrap().pop().unwrap();
  // Wait refreshes pending_since and re-emits.
  cb(false);
  assert!(mgr.get_state_with_host(&host).pending.is_some());

  // Trigger again after threshold and choose Quit without saving (escalates over StopServer).
  host.intent.request(ShutdownAction::StopServer);
  mgr.set_pending_since_for_test(Some(Instant::now() - Duration::from_secs(5)));
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let (req_id2, cb2) = host.unresponsive_dialogs.lock().unwrap().pop().unwrap();
  assert_eq!(req_id2, req_id);
  cb2(true);
  assert_eq!(host.intent.action(), Some(ShutdownAction::Quit));
  assert!(mgr.get_state_with_host(&host).pending.is_none());

  // Panic inside Phase 2c unwinds ExecutorOwnershipGuard and releases resolving + restores pending.
  let mgr2 = Arc::new(CloseRequestManager::new());
  let host2 = MockHost::new(CloseBehavior::Minimize);
  host2.hide_panic.store(true, Ordering::Release);
  mgr2.trigger_native_with_host(&host2, CloseTriggerSource::WindowClose);
  let p = mgr2.get_state_with_host(&host2).pending.unwrap();
  let res = mgr2
    .resolve_with_host(
      host2.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Minimize,
      None,
    )
    .await;
  assert!(res.is_err());
  let after = mgr2.get_state_with_host(&host2);
  assert!(!after.resolving);
  assert_eq!(
    after.last_resolution.unwrap().status,
    CloseResolutionStatus::Failed
  );
  assert_eq!(after.pending.unwrap().revision, p.revision + 1);
}

#[tokio::test]
async fn f6_lock_hierarchy_never_reads_shutdown_intent_under_close_manager_mutex() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Minimize);
  let snapshot_calls = Arc::new(AtomicUsize::new(0));
  let mgr_check = Arc::clone(&mgr);
  let calls_check = Arc::clone(&snapshot_calls);
  *host.on_shutdown_snapshot_hook.lock().unwrap() = Some(Arc::new(move || {
    calls_check.fetch_add(1, Ordering::AcqRel);
    assert!(
      !mgr_check.is_meta_locked_for_test(),
      "lock hierarchy violation: host.shutdown_snapshot() called while close-manager leaf mutex is held"
    );
  }));

  // Direct hide, show, hide-with-followup, and hide-during-active-exit.
  assert_eq!(
    mgr.request_hide_main_with_host(&host, None).unwrap(),
    WindowOpOutcome::Completed
  );
  assert_eq!(
    mgr.request_show_main_with_host(&host).unwrap(),
    WindowOpOutcome::Completed
  );
  assert_eq!(
    mgr
      .request_hide_main_with_host(&host, Some((99, 1)))
      .unwrap(),
    WindowOpOutcome::Completed
  );

  // Trigger, resolve, and external shutdown paths.
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let p = mgr.get_state_with_host(&host).pending.unwrap();
  let _ = mgr
    .resolve_with_host(
      host.clone(),
      p.request_id,
      p.revision,
      CloseResolveAction::Minimize,
      None,
    )
    .await
    .unwrap();

  host.intent.request(ShutdownAction::Quit);
  assert_eq!(
    mgr
      .request_hide_main_with_host(&host, Some((100, 1)))
      .unwrap(),
    WindowOpOutcome::SkippedExitActive
  );
  mgr.on_external_shutdown_with_host(&host);
  assert!(snapshot_calls.load(Ordering::Acquire) >= 6);
}

#[test]
fn f7_and_f11_window_op_drain_executes_shutdown_followup_and_idle_show_skips_active_exit() {
  // F7: StopServer arrives while request_hide_main_with_host owns resolving = true,
  // with a pending Ask close request. When hide finishes and drains, it must execute
  // the post-StopServer Quit follow-up rather than stranding pending.
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  assert!(mgr.get_state_with_host(&host).pending.is_some());

  let mgr_hook = Arc::clone(&mgr);
  let host_hook = host.clone();
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    host_hook.intent.request(ShutdownAction::StopServer);
    mgr_hook.on_external_shutdown_with_host(&host_hook);
  }));

  assert_eq!(
    mgr.request_hide_main_with_host(&host, None).unwrap(),
    WindowOpOutcome::Completed
  );
  let after = mgr.get_state_with_host(&host);
  assert!(after.pending.is_none());
  assert!(!after.resolving);
  assert_eq!(host.intent.action(), Some(ShutdownAction::Quit));
  assert_eq!(
    after.last_resolution.unwrap().action,
    CloseResolveAction::Quit
  );

  // F11: Idle Show must return SkippedExitActive and never call show_main when exit is active.
  let shows_before = host.show_count.load(Ordering::Acquire);
  assert_eq!(
    mgr.request_show_main_with_host(&host).unwrap(),
    WindowOpOutcome::SkippedExitActive
  );
  assert_eq!(host.show_count.load(Ordering::Acquire), shows_before);
}

#[test]
fn f7_ownership_retained_through_post_shutdown_followup_and_panic_cleanup() {
  // 1. Drain path: resolving stays true during QuitFollowup execution so a concurrent Show
  //    queues instead of executing immediately, and is discarded once Quit activates exit.
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let shows_before = host.show_count.load(Ordering::Acquire);

  let mgr_hide = Arc::clone(&mgr);
  let host_hide = host.clone();
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    host_hide.intent.request(ShutdownAction::StopServer);
    mgr_hide.on_external_shutdown_with_host(&host_hide);
  }));

  let observed_resolving_in_quit = Arc::new(AtomicBool::new(false));
  let concurrent_show_outcome = Arc::new(Mutex::new(None));
  let mgr_quit = Arc::clone(&mgr);
  let host_quit = host.clone();
  let obs_flag = Arc::clone(&observed_resolving_in_quit);
  let show_out = Arc::clone(&concurrent_show_outcome);
  *host.on_quit_hook.lock().unwrap() = Some(Arc::new(move || {
    obs_flag.store(
      mgr_quit.get_state_with_host(&host_quit).resolving,
      Ordering::Release,
    );
    let outcome = mgr_quit.request_show_main_with_host(&host_quit).unwrap();
    *show_out.lock().unwrap() = Some(outcome);
  }));

  assert_eq!(
    mgr.request_hide_main_with_host(&host, None).unwrap(),
    WindowOpOutcome::Completed
  );
  assert!(observed_resolving_in_quit.load(Ordering::Acquire));
  assert_eq!(
    *concurrent_show_outcome.lock().unwrap(),
    Some(WindowOpOutcome::Queued)
  );
  assert_eq!(host.show_count.load(Ordering::Acquire), shows_before);
  let after = mgr.get_state_with_host(&host);
  assert!(!after.resolving);
  assert!(after.pending.is_none());
  assert_eq!(host.intent.action(), Some(ShutdownAction::Quit));
  assert_eq!(
    after.last_resolution.unwrap().action,
    CloseResolveAction::Quit
  );

  // 2. External shutdown path while idle: claims resolving before running QuitFollowup
  //    so concurrent Show queues and is discarded once exit activates.
  let mgr2 = Arc::new(CloseRequestManager::new());
  let host2 = MockHost::new(CloseBehavior::Ask);
  mgr2.trigger_native_with_host(&host2, CloseTriggerSource::WindowClose);
  let shows_before_ext = host2.show_count.load(Ordering::Acquire);
  let obs2 = Arc::new(AtomicBool::new(false));
  let show_out2 = Arc::new(Mutex::new(None));
  let mgr2_q = Arc::clone(&mgr2);
  let host2_q = host2.clone();
  let obs2_c = Arc::clone(&obs2);
  let show_out2_c = Arc::clone(&show_out2);
  *host2.on_quit_hook.lock().unwrap() = Some(Arc::new(move || {
    obs2_c.store(
      mgr2_q.get_state_with_host(&host2_q).resolving,
      Ordering::Release,
    );
    let outcome = mgr2_q.request_show_main_with_host(&host2_q).unwrap();
    *show_out2_c.lock().unwrap() = Some(outcome);
  }));
  host2.intent.request(ShutdownAction::StopServer);
  mgr2.on_external_shutdown_with_host(&host2);
  assert!(obs2.load(Ordering::Acquire));
  assert_eq!(*show_out2.lock().unwrap(), Some(WindowOpOutcome::Queued));
  assert_eq!(host2.show_count.load(Ordering::Acquire), shows_before_ext);
  assert!(!mgr2.get_state_with_host(&host2).resolving);
  assert_eq!(host2.intent.action(), Some(ShutdownAction::Quit));

  // 3. Panic inside post-shutdown QuitFollowup is caught cleanly: consumed follow-up is
  //    recorded as Failed (not lost), and resolving is released without unwinding.
  let mgr3 = Arc::new(CloseRequestManager::new());
  let host3 = MockHost::new(CloseBehavior::Ask);
  mgr3.trigger_native_with_host(&host3, CloseTriggerSource::WindowClose);
  let req3 = mgr3.get_state_with_host(&host3).pending.unwrap();
  host3.quit_panic.store(true, Ordering::Release);
  host3.intent.request(ShutdownAction::StopServer);
  mgr3.on_external_shutdown_with_host(&host3);
  let after3 = mgr3.get_state_with_host(&host3);
  assert!(!after3.resolving);
  assert!(after3.pending.is_none());
  let res3 = after3.last_resolution.expect("consumed follow-up recorded");
  assert_eq!(res3.request_id, req3.request_id);
  assert_eq!(res3.revision, req3.revision);
  assert_eq!(res3.action, CloseResolveAction::Quit);
  assert_eq!(res3.status, CloseResolutionStatus::Failed);
}

#[test]
fn f16_drain_rechecks_shutdown_when_external_stop_server_races_stale_snapshot() {
  // Exact F16 interleaving:
  // 1. Drain reads an inactive shutdown snapshot before acquiring meta.
  // 2. External StopServer activates shutdown and calls on_external_shutdown_with_host,
  //    which observes resolving == true and leaves follow-up processing to the owner.
  // 3. Drain acquires meta, observes shutdown_recheck_needed, re-reads fresh snapshot,
  //    and executes the post-StopServer QuitFollowup instead of releasing with stale snap.
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let pending = mgr.get_state_with_host(&host).pending.unwrap();

  let mgr_hook = Arc::clone(&mgr);
  let host_hook = host.clone();
  let injected = Arc::new(AtomicBool::new(false));
  let injected_c = Arc::clone(&injected);
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    let mgr_after = Arc::clone(&mgr_hook);
    let host_after = host_hook.clone();
    let injected_inner = Arc::clone(&injected_c);
    *host_hook.after_shutdown_snapshot_hook.lock().unwrap() = Some(Arc::new(move || {
      if !injected_inner.swap(true, Ordering::AcqRel) {
        *host_after.after_shutdown_snapshot_hook.lock().unwrap() = None;
        host_after.intent.request(ShutdownAction::StopServer);
        mgr_after.on_external_shutdown_with_host(&host_after);
      }
    }));
  }));

  assert_eq!(
    mgr.request_hide_main_with_host(&host, None).unwrap(),
    WindowOpOutcome::Completed
  );
  assert!(injected.load(Ordering::Acquire));

  let after = mgr.get_state_with_host(&host);
  assert!(!after.resolving);
  assert!(after.pending.is_none());
  assert_eq!(host.intent.action(), Some(ShutdownAction::Quit));
  let res = after.last_resolution.expect("QuitFollowup recorded");
  assert_eq!(res.request_id, pending.request_id);
  assert_eq!(res.revision, pending.revision);
  assert_eq!(res.action, CloseResolveAction::Quit);
  assert_eq!(res.status, CloseResolutionStatus::Accepted);
}

#[test]
fn f16_drain_rechecks_shutdown_when_external_quit_races_stale_snapshot_with_queued_show() {
  // Same F16 interleaving with external Quit while PendingWindowOp::Show is queued:
  // drain must re-read exit_active == true and skip show_main rather than showing
  // the window during active exit.
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let shows_before = host.show_count.load(Ordering::Acquire);

  let mgr_hook = Arc::clone(&mgr);
  let host_hook = host.clone();
  let injected = Arc::new(AtomicBool::new(false));
  let injected_c = Arc::clone(&injected);
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    // Queue a Show while resolving == true.
    assert_eq!(
      mgr_hook.request_show_main_with_host(&host_hook).unwrap(),
      WindowOpOutcome::Queued
    );
    let mgr_after = Arc::clone(&mgr_hook);
    let host_after = host_hook.clone();
    let injected_inner = Arc::clone(&injected_c);
    *host_hook.after_shutdown_snapshot_hook.lock().unwrap() = Some(Arc::new(move || {
      if !injected_inner.swap(true, Ordering::AcqRel) {
        *host_after.after_shutdown_snapshot_hook.lock().unwrap() = None;
        host_after.intent.request(ShutdownAction::Quit);
        mgr_after.on_external_shutdown_with_host(&host_after);
      }
    }));
  }));

  assert_eq!(
    mgr.request_hide_main_with_host(&host, None).unwrap(),
    WindowOpOutcome::Completed
  );
  assert!(injected.load(Ordering::Acquire));
  assert_eq!(host.show_count.load(Ordering::Acquire), shows_before);

  let after = mgr.get_state_with_host(&host);
  assert!(!after.resolving);
  assert!(after.pending.is_none());
  assert_eq!(
    after.last_resolution.unwrap().status,
    CloseResolutionStatus::Superseded
  );
}

#[tokio::test]
async fn f17_executor_drop_survives_double_panic_in_post_shutdown_and_drain_without_losing_followup(
) {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let first = mgr.get_state_with_host(&host).pending.unwrap();

  let mgr_hook = Arc::clone(&mgr);
  let host_hook = host.clone();
  // During Phase 2c hide_main: activate StopServer, enqueue a follow-up WindowClose (Ask)
  // plus a queued Show, arm panics on quit_with_result, show_main, and emit_close_request,
  // then panic out of hide_main so ExecutorOwnershipGuard::drop runs during unwinding.
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    host_hook.intent.request(ShutdownAction::StopServer);
    mgr_hook.trigger_native_with_host(&host_hook, CloseTriggerSource::WindowClose);
    host_hook.quit_panic.store(true, Ordering::Release);
    host_hook.show_panic.store(true, Ordering::Release);
    host_hook.emit_panic.store(true, Ordering::Release);
    panic!("simulated primary hide_main panic");
  }));

  let err = mgr
    .resolve_with_host(
      host.clone(),
      first.request_id,
      first.revision,
      CloseResolveAction::Minimize,
      None,
    )
    .await
    .unwrap_err();
  assert!(err.contains("terminated unexpectedly"));

  host.emit_panic.store(false, Ordering::Release);
  let after = mgr.get_state_with_host(&host);
  assert!(!after.resolving);
  assert!(after.pending.is_none());
  let res = after
    .last_resolution
    .expect("consumed QuitFollowup recorded as Failed");
  assert_eq!(res.action, CloseResolveAction::Quit);
  assert_eq!(res.status, CloseResolutionStatus::Failed);
}

#[tokio::test]
async fn f17_executor_drop_survives_shutdown_snapshot_panic_and_releases_resolving() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);
  mgr.trigger_native_with_host(&host, CloseTriggerSource::WindowClose);
  let first = mgr.get_state_with_host(&host).pending.unwrap();

  let host_hook = host.clone();
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    host_hook
      .shutdown_snapshot_panic
      .store(true, Ordering::Release);
    panic!("simulated primary hide_main panic");
  }));

  let err = mgr
    .resolve_with_host(
      host.clone(),
      first.request_id,
      first.revision,
      CloseResolveAction::Minimize,
      None,
    )
    .await
    .unwrap_err();
  assert!(err.contains("terminated unexpectedly"));

  host.shutdown_snapshot_panic.store(false, Ordering::Release);
  let after = mgr.get_state_with_host(&host);
  assert!(!after.resolving);
  let res = after.last_resolution.expect("primary failure recorded");
  assert_eq!(res.request_id, first.request_id);
  assert_eq!(res.revision, first.revision);
  assert_eq!(res.action, CloseResolveAction::Minimize);
  assert_eq!(res.status, CloseResolutionStatus::Failed);
}

#[test]
fn f17_window_op_drop_survives_double_panic_and_records_failed_hide_followup() {
  let mgr = Arc::new(CloseRequestManager::new());
  let host = MockHost::new(CloseBehavior::Ask);

  let mgr_hook = Arc::clone(&mgr);
  let host_hook = host.clone();
  *host.on_hide_hook.lock().unwrap() = Some(Arc::new(move || {
    assert_eq!(
      mgr_hook.request_show_main_with_host(&host_hook).unwrap(),
      WindowOpOutcome::Queued
    );
    host_hook.show_panic.store(true, Ordering::Release);
    host_hook.emit_panic.store(true, Ordering::Release);
    panic!("simulated hide_main panic with followup");
  }));

  let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    let _ = mgr.request_hide_main_with_host(&host, Some((77, 2)));
  }));
  assert!(res.is_err());

  host.show_panic.store(false, Ordering::Release);
  host.emit_panic.store(false, Ordering::Release);
  let after = mgr.get_state_with_host(&host);
  assert!(!after.resolving);
  let rec = after
    .last_resolution
    .expect("hide followup failure recorded on drop");
  assert_eq!(rec.request_id, 77);
  assert_eq!(rec.revision, 2);
  assert_eq!(rec.action, CloseResolveAction::Minimize);
  assert_eq!(rec.status, CloseResolutionStatus::Failed);
}
