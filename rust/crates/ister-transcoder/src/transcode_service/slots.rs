//! Who may run: one pass per generation key, a slot per media file, a bounded pool for the
//! passes that encode, a budget for background work, and interactive work that takes the place
//! of the youngest background pass when there is none left.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

use super::playlist_state::has_done_marker;
use super::{
    CURRENT_PASS, Capacity, ENDED_CAPACITY, EndOutcome, EndedPassView, HlsTranscodeService, PassError, PassHandle,
    PassStarter, Progress, RunningPass, RunningPassView, State, copies_its_stream, locked, now_millis, rendition_of,
    segment_prefix_of, start_segment_of,
};

const PREEMPTED_REASON: &str = "interrupted to make room for other work on this file or for interactive playback";

impl RunningPass {
    fn new(generation_key: &str, media_file_id: &str, background: bool, pooled: bool) -> Self {
        Self {
            generation_key: generation_key.to_string(),
            media_file_id: media_file_id.to_string(),
            background,
            pooled,
            started_at_millis: now_millis(),
            interrupt: CancellationToken::new(),
            interruptible: AtomicBool::new(true),
            progress: std::sync::Mutex::new(Progress::default()),
            cleanup: std::sync::Mutex::default(),
        }
    }

    /// What the pass delivered so far.
    pub(super) fn progress(&self, first: Option<i32>, last: Option<i32>, segments: usize) {
        let mut progress = locked(&self.progress);
        progress.first_segment = first;
        progress.last_segment = last;
        progress.segments = segments;
    }

    /// Set by the pass itself when it stops before the end of the file, and why.
    pub(super) fn note(&self, outcome: EndOutcome, reason: &str) {
        locked(&self.progress).noted = Some((outcome, reason.to_string()));
    }

    /// Work the pass leaves behind when it is dropped halfway; its slot waits for it.
    pub(super) fn leaves_behind(&self, work: tokio::task::JoinHandle<()>) {
        locked(&self.cleanup).push(work);
    }

    pub(super) fn generation_key(&self) -> &str {
        &self.generation_key
    }

    /// Interrupts the pass if it is still running; false when the pass already finished.
    fn interrupt_if_running(&self) -> bool {
        if !self.interruptible.load(Ordering::SeqCst) {
            return false;
        }
        self.interrupt.cancel();
        true
    }

    fn running_view(&self) -> RunningPassView {
        let progress = locked(&self.progress);
        RunningPassView {
            generation_key: self.generation_key.clone(),
            media_file_id: self.media_file_id.clone(),
            background: self.background,
            started_at_millis: self.started_at_millis,
            start_segment: start_segment_of(&self.generation_key),
            last_segment: progress.last_segment.unwrap_or(-1),
            segments: progress.segments as i32,
        }
    }

    fn ended_view(&self, outcome: EndOutcome, reason: Option<String>) -> EndedPassView {
        let progress = locked(&self.progress);
        EndedPassView {
            generation_key: self.generation_key.clone(),
            media_file_id: self.media_file_id.clone(),
            background: self.background,
            started_at_millis: self.started_at_millis,
            ended_at_millis: now_millis(),
            start_segment: start_segment_of(&self.generation_key),
            first_segment: progress.first_segment.unwrap_or(-1),
            last_segment: progress.last_segment.unwrap_or(-1),
            segments: progress.segments as i32,
            outcome,
            reason,
        }
    }
}

impl State {
    /// The running passes that hold a place in the bounded pool.
    fn pooled_passes_running(&self) -> usize {
        self.running_passes.values().filter(|pass| pass.pooled).count()
    }

    /// The key is marked before the interrupt so the pass's failure handling always sees it;
    /// when the pass turns out to have finished already, the mark is rolled back.
    pub(super) fn preempt_pass(&mut self, pass: &RunningPass) {
        self.preempted_keys.insert(pass.generation_key.clone());
        if !pass.interrupt_if_running() {
            self.preempted_keys.remove(&pass.generation_key);
        }
    }

    /// The running passes of a media file, but for the one with `except` as its key.
    pub(super) fn running_passes_of(&self, media_file_id: &str, except: Option<&str>) -> Vec<Arc<RunningPass>> {
        self.running_passes
            .values()
            .filter(|pass| pass.media_file_id == media_file_id && Some(pass.generation_key.as_str()) != except)
            .cloned()
            .collect()
    }

    fn remember_ended(&mut self, ended: EndedPassView) {
        self.recently_ended.push_front(ended);
        self.recently_ended.truncate(ENDED_CAPACITY);
    }
}

impl HlsTranscodeService {
    /// The passes currently executing, oldest first.
    pub fn running_passes_snapshot(&self) -> Vec<RunningPassView> {
        let mut running: Vec<RunningPassView> = self.state().running_passes.values().map(|pass| pass.running_view()).collect();
        running.sort_by_key(|pass| pass.started_at_millis);
        running
    }

    /// The passes that ended most recently, newest first. Passes that were dropped before they
    /// ran are not in it.
    pub fn recently_ended_snapshot(&self) -> Vec<EndedPassView> {
        self.state().recently_ended.iter().cloned().collect()
    }

    /// File slots and pool places in use, and the passes that wait for either.
    pub fn capacity(&self) -> Capacity {
        let state = self.state();
        let running = state.running_passes.len();
        let asked = state.active_generations.values().filter(|pass| !pass.is_done()).count();
        let files = self.settings.max_concurrent_files;
        Capacity {
            file_slots: files,
            file_slots_in_use: files.saturating_sub(self.concurrent_file_slots.available_permits()),
            pass_threads: self.settings.max_concurrent_passes,
            passes_running: state.pooled_passes_running(),
            passes_waiting: asked.saturating_sub(running),
        }
    }

    /// Whether a pass with this key is queued or running.
    pub fn is_pass_active(&self, key: &str) -> bool {
        self.state().active_generations.get(key).is_some_and(|pass| !pass.is_done())
    }

    /// The pass with this key: queued, running or over; `None` when there is none to remember.
    pub fn get_active_future(&self, key: &str) -> Option<PassHandle> {
        self.state().active_generations.get(key).cloned()
    }

    /// Whether the pass with this key ran to a normal end and its rendition is complete on disk.
    pub fn has_completed_pass(&self, key: &str) -> bool {
        let mut state = self.state();
        let Some(pass) = state.active_generations.get(key).cloned() else { return false };
        pass.is_done() && !pass.is_completed_exceptionally() && !self.forget_if_wiped_from_disk(&mut state, key)
    }

    /// A pass that completed normally always left its done marker behind (it is written before
    /// the pass is settled). A missing marker means the cache dir was wiped underneath the
    /// in-memory record — by a re-analysis, which cannot reach this bookkeeping. The record is
    /// forgotten so the next request starts a fresh pass, instead of answering "segment not
    /// produced" for every segment until the next restart.
    ///
    /// Returns true when the record was stale (and is now removed).
    fn forget_if_wiped_from_disk(&self, state: &mut State, key: &str) -> bool {
        // not a pass key: nothing on disk to judge by
        let (Some(segment_prefix), Some(cache_dir)) = (segment_prefix_of(key), self.cache_dir_of_key(key)) else {
            return false;
        };
        if has_done_marker(&cache_dir, &segment_prefix) {
            return false;
        }
        if state.active_generations.remove(key).is_some() {
            info!("Pass {key} completed but its output was removed from disk; it will be restarted");
        }
        true
    }

    /// A pass that ended without completing its rendition — it reached a segment that was
    /// already there, or the end of what it was asked for — leaves no record: the next request
    /// for a missing segment of the rendition must be able to start a pass.
    fn forget_unless_rendition_done(&self, state: &mut State, key: &str, handle: &PassHandle) {
        let (Some(segment_prefix), Some(cache_dir)) = (segment_prefix_of(key), self.cache_dir_of_key(key)) else {
            return;
        };
        if !has_done_marker(&cache_dir, &segment_prefix) {
            remove_if_same(state, key, handle);
        }
    }

    /// Lets a later request start this pass again; used when its outcome is no longer worth
    /// remembering.
    pub fn forget_pass(&self, key: &str) {
        let mut state = self.state();
        if state.active_generations.get(key).is_some_and(PassHandle::is_done) {
            state.active_generations.remove(key);
        }
    }

    /// Whether the pass with this key is over and failed.
    pub fn has_failed_pass(&self, key: &str) -> bool {
        self.state().active_generations.get(key).is_some_and(PassHandle::is_completed_exceptionally)
    }

    /// True while at least one pass for this file is queued or still encoding. Used by the tmp
    /// cleanup to avoid deleting a transcode working directory that is in active use.
    pub fn has_active_pass_for_file(&self, media_file_id: Uuid) -> bool {
        let prefix = format!("{media_file_id}_");
        self.state().active_generations.iter().any(|(key, pass)| key.starts_with(&prefix) && !pass.is_done())
    }

    /// Whether a pass for this file is queued, running or ended normally.
    pub fn has_any_active_or_completed_pass_for_file(&self, media_file_id: Uuid) -> bool {
        let prefix = format!("{media_file_id}_");
        self.state()
            .active_generations
            .iter()
            .any(|(key, pass)| key.starts_with(&prefix) && !pass.is_completed_exceptionally())
    }

    /// Start segments of the passes on `rendition` that are queued or running in this process.
    pub fn active_starts(&self, rendition: &str) -> std::collections::HashSet<i32> {
        self.state()
            .active_generations
            .iter()
            .filter(|(key, pass)| !pass.is_done() && rendition_of(key) == rendition)
            .filter_map(|(key, _)| match key.split_once(super::RANGE_SEPARATOR) {
                Some((_, start)) => start.parse().ok(),
                None => Some(0),
            })
            .collect()
    }

    /// Ensures a pass is queued or running for the given generation key.
    ///
    /// Idempotent: if a pass is already in progress, this is a no-op. If the previous pass
    /// failed, or completed while its output was cleared since, a new pass is started.
    ///
    /// The first pass for a media file acquires a file slot. Subsequent passes for the same
    /// file reuse it. The slot is released when all passes for that file have ended. The slot is
    /// waited for in a task of its own, so the caller never waits; a segment request times out
    /// when no slot comes free in time.
    ///
    /// `background` is pre-transcode/prefetch work: it only runs on spare capacity (it never
    /// waits for a slot) and may be preempted when interactive work needs its slot or its place
    /// in the pool.
    ///
    /// `pass_starter` is what the pass does, usually one of the `start_…_pass` methods; it is
    /// not polled before the pass has its slot and its place, and it is dropped where it stands
    /// when the pass is preempted.
    pub fn ensure_pass_started<F>(self: &Arc<Self>, generation_key: &str, pass_starter: F, background: bool)
    where
        F: Future<Output = Result<(), PassError>> + Send + 'static,
    {
        let pass_starter: PassStarter = Box::pin(pass_starter);
        let media_file_id = generation_key.split('_').next().unwrap_or(generation_key).to_string();
        let mut state = self.state();
        if let Some(existing) = state.active_generations.get(generation_key) {
            if !existing.is_done() {
                return; // pass already queued or running
            }
            if existing.is_completed_exceptionally() {
                if background {
                    // Don't burn background budget retrying an input that already failed; an
                    // interactive request may still force a restart below.
                    debug!("Skipping background restart of previously failed pass {generation_key}");
                    return;
                }
                warn!("Previous FFmpeg pass for {generation_key} failed, restarting");
            }
        }
        // An interactive request for a file whose slot was acquired as background promotes the
        // file: it keeps its slot but is no longer preemptable, and the budget frees up.
        if !background && state.files_with_background_budget.remove(&media_file_id) {
            state.preempted_files.remove(&media_file_id);
            self.background_file_budget.add_permits(1);
        }
        let queued = state.active_passes_per_file.entry(media_file_id.clone()).or_insert(0);
        let is_first_pass_for_file = *queued == 0;
        *queued += 1;
        let handle = PassHandle::pending();
        state.active_generations.insert(generation_key.to_string(), handle.clone());
        if background {
            // Slot acquisition does not wait for background work, so it happens here: by the
            // time a sibling pass of the same file is registered, the file either holds its
            // slot or this pass (and its count) is already gone.
            if is_first_pass_for_file && !self.try_acquire_background_slot(&mut state, &media_file_id) {
                self.drop_background_pass(&mut state, generation_key, &media_file_id, &handle, "no background file slot available");
                return;
            }
            self.submit_pass(&mut state, generation_key.to_string(), media_file_id, true, pass_starter, handle);
        } else {
            // The file slot is waited for in a task of its own, NOT inside the pass pool: if
            // slot-waiters took places in the pool, a full pool of waiting first-passes would
            // starve the queued passes of the slot-holding files (deadlock until timeout).
            let service = self.clone();
            let generation_key = generation_key.to_string();
            tokio::spawn(async move {
                service.run_pass_with_slot(generation_key, media_file_id, is_first_pass_for_file, pass_starter, handle).await;
            });
        }
    }

    async fn run_pass_with_slot(
        self: Arc<Self>,
        generation_key: String,
        media_file_id: String,
        is_first_pass_for_file: bool,
        pass_starter: PassStarter,
        handle: PassHandle,
    ) {
        if is_first_pass_for_file {
            if let Err(error) = self.acquire_transcode_slot_preempting(&media_file_id).await {
                handle.complete(Err(error));
                return;
            }
        }
        let mut state = self.state();
        if !copies_its_stream(&generation_key) {
            self.preempt_background_pass_for_thread_if_needed(&mut state);
        }
        self.submit_pass(&mut state, generation_key, media_file_id, false, pass_starter, handle);
    }

    fn submit_pass(
        self: &Arc<Self>,
        state: &mut State,
        generation_key: String,
        media_file_id: String,
        background: bool,
        pass_starter: PassStarter,
        handle: PassHandle,
    ) {
        // Background copies stay in the bounded pool: they are held back by its budget.
        let pooled = background || !copies_its_stream(&generation_key);
        if self.shut_down.load(Ordering::SeqCst) {
            self.release_transcode_slot_if_done(state, &media_file_id);
            handle.complete(Err(PassError::Failed("the transcode service is shut down".to_string())));
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            let place = if pooled {
                match service.pass_pool.clone().acquire_owned().await {
                    Ok(place) => Some(place),
                    Err(_) => {
                        // The pool is closed: the service went down while this pass was queued.
                        service.release_transcode_slot_if_done(&mut service.state(), &media_file_id);
                        handle.complete(Err(PassError::Failed("the transcode service is shut down".to_string())));
                        return;
                    }
                }
            } else {
                None
            };
            service.run_pass(generation_key, media_file_id, background, pooled, pass_starter, handle).await;
            drop(place);
        });
    }

    /// Why a pass failed, in words for whoever looks at what ended.
    fn failure_of(state: &mut State, generation_key: &str, failure: &PassError) -> String {
        if matches!(failure, PassError::Timing(_)) {
            // The file switched to from-zero passes; the retry must not find a failure here.
            state.active_generations.remove(generation_key);
        }
        failure.to_string()
    }

    async fn run_pass(
        self: &Arc<Self>,
        generation_key: String,
        media_file_id: String,
        background: bool,
        pooled: bool,
        pass_starter: PassStarter,
        handle: PassHandle,
    ) {
        let running_pass = {
            let mut state = self.state();
            if background && state.preempted_files.contains(&media_file_id) {
                // Queued pass of a file that was preempted while this task waited for its place:
                // don't start FFmpeg, just drain the bookkeeping so the slot frees up quickly.
                self.drop_background_pass(&mut state, &generation_key, &media_file_id, &handle, "file was preempted by interactive work");
                return;
            }
            if background {
                match self.background_pass_budget.try_acquire() {
                    Ok(budget) => budget.forget(),
                    Err(_) => {
                        self.drop_background_pass(&mut state, &generation_key, &media_file_id, &handle, "background pass budget exhausted");
                        return;
                    }
                }
            }
            let running_pass = Arc::new(RunningPass::new(&generation_key, &media_file_id, background, pooled));
            state.running_passes.insert(generation_key.clone(), running_pass.clone());
            running_pass
        };

        let result = {
            let pass = CURRENT_PASS.scope(running_pass.clone(), pass_starter);
            tokio::pin!(pass);
            tokio::select! {
                biased;
                () = running_pass.interrupt.cancelled() => Err(PassError::Interrupted(generation_key.clone())),
                result = &mut pass => result,
            }
            // What the pass was doing is dropped here: its FFmpeg dies with it.
        };
        // An interrupted pass is still removing its work directory; the file keeps its slot
        // until nothing of it writes there any more.
        let left_behind: Vec<_> = std::mem::take(&mut *locked(&running_pass.cleanup));
        for work in left_behind {
            let _ = work.await;
        }

        {
            let mut state = self.state();
            let (outcome, reason) = match &result {
                Ok(()) => {
                    self.forget_unless_rendition_done(&mut state, &generation_key, &handle);
                    match locked(&running_pass.progress).noted.clone() {
                        Some((outcome, reason)) => (outcome, Some(reason)),
                        None => (EndOutcome::Finished, None),
                    }
                }
                Err(failure) => {
                    if state.preempted_keys.remove(&generation_key) {
                        // Preempted, not failed: forget the pass so a later event can restart it.
                        state.active_generations.remove(&generation_key);
                        info!("Pass {generation_key} preempted");
                        (EndOutcome::Preempted, Some(PREEMPTED_REASON.to_string()))
                    } else {
                        (EndOutcome::Failed, Some(Self::failure_of(&mut state, &generation_key, failure)))
                    }
                }
            };
            handle.complete(result.clone());
            state.remember_ended(running_pass.ended_view(outcome, reason));
            running_pass.interruptible.store(false, Ordering::SeqCst);
            state.running_passes.remove(&generation_key);
            if background {
                self.background_pass_budget.add_permits(1);
            }
        }
        if background {
            self.notify_background_pass_finished(&media_file_id, &handle).await;
        }
        self.release_transcode_slot_if_done(&mut self.state(), &media_file_id);
    }

    /// Lets a finished background pass hand its freed budget to the next pass of the same file.
    /// Without it, the passes that found no budget when the file was first requested stay
    /// dropped until the next pre-transcode cycle, so a file with many streams needs as many
    /// cycles as it has passes to finish. Fired before the file's count of passes drops to
    /// zero, so the follow-up pass inherits the file slot rather than racing another file for it.
    async fn notify_background_pass_finished(&self, media_file_id: &str, handle: &PassHandle) {
        let listener = locked(&self.background_pass_finished_listener).clone();
        let Some(listener) = listener else { return };
        if handle.is_completed_exceptionally() || self.state().preempted_files.contains(media_file_id) {
            return;
        }
        match Uuid::parse_str(media_file_id) {
            Ok(media_file_id) => listener(media_file_id).await,
            Err(error) => warn!("Failed to start a follow-up background pass for {media_file_id}: {error}"),
        }
    }

    /// Drops a background pass that cannot (or should no longer) run. The generation key is
    /// removed so a later scheduler/prefetch event simply retries; nothing is queued.
    fn drop_background_pass(&self, state: &mut State, generation_key: &str, media_file_id: &str, handle: &PassHandle, reason: &str) {
        info!("Dropping background pass {generation_key}: {reason}");
        state.active_generations.remove(generation_key);
        handle.complete(Err(PassError::Dropped(reason.to_string())));
        self.release_transcode_slot_if_done(state, media_file_id);
    }

    fn try_acquire_background_slot(&self, state: &mut State, media_file_id: &str) -> bool {
        let Ok(budget) = self.background_file_budget.try_acquire() else { return false };
        let Ok(slot) = self.concurrent_file_slots.try_acquire() else {
            return false; // the budget goes back as `budget` is dropped
        };
        budget.forget();
        slot.forget();
        state.files_with_background_budget.insert(media_file_id.to_string());
        state.files_with_acquired_slot.insert(media_file_id.to_string());
        debug!("Acquired background transcode slot: {media_file_id}");
        true
    }

    /// Interactive slot acquisition: when no slot is free, the youngest background file is
    /// preempted (its running passes are interrupted, which releases its slot) before falling
    /// back to waiting for one.
    async fn acquire_transcode_slot_preempting(&self, media_file_id: &str) -> Result<(), PassError> {
        {
            let mut state = self.state();
            if let Ok(slot) = self.concurrent_file_slots.try_acquire() {
                slot.forget();
                state.files_with_acquired_slot.insert(media_file_id.to_string());
                debug!("Acquired transcode slot: {media_file_id}");
                return Ok(());
            }
            Self::preempt_youngest_background_file(&mut state);
        }
        debug!(
            "Waiting for transcode slot: {media_file_id} (available: {})",
            self.concurrent_file_slots.available_permits()
        );
        match self.concurrent_file_slots.acquire().await {
            Ok(slot) => {
                slot.forget();
                self.state().files_with_acquired_slot.insert(media_file_id.to_string());
                debug!("Acquired transcode slot: {media_file_id}");
                Ok(())
            }
            Err(_) => {
                if let Some(queued) = self.state().active_passes_per_file.get_mut(media_file_id) {
                    *queued = queued.saturating_sub(1);
                }
                Err(PassError::Failed("Interrupted waiting for transcode slot".to_string()))
            }
        }
    }

    fn preempt_youngest_background_file(state: &mut State) {
        let youngest = state
            .running_passes
            .values()
            .filter(|pass| pass.background && state.files_with_background_budget.contains(&pass.media_file_id))
            .max_by_key(|pass| pass.started_at_millis)
            .map(|pass| pass.media_file_id.clone());
        let Some(youngest) = youngest else { return };
        info!("Preempting background transcode of {youngest} for interactive playback");
        state.preempted_files.insert(youngest.clone());
        for pass in state.running_passes_of(&youngest, None) {
            state.preempt_pass(&pass);
        }
    }

    /// When the pass pool is saturated and a background pass is running, interrupt the youngest
    /// background pass so the interactive pass that is about to be submitted gets its place.
    fn preempt_background_pass_for_thread_if_needed(&self, state: &mut State) {
        if state.pooled_passes_running() < self.settings.max_concurrent_passes {
            return;
        }
        let youngest = state.running_passes.values().filter(|pass| pass.background).max_by_key(|pass| pass.started_at_millis).cloned();
        if let Some(youngest) = youngest {
            state.preempt_pass(&youngest);
        }
    }

    pub(super) fn release_transcode_slot_if_done(&self, state: &mut State, media_file_id: &str) {
        let Some(queued) = state.active_passes_per_file.get_mut(media_file_id) else { return };
        *queued = queued.saturating_sub(1);
        if *queued > 0 {
            return;
        }
        if state.files_with_acquired_slot.remove(media_file_id) {
            self.concurrent_file_slots.add_permits(1);
            debug!("Released transcode slot: {media_file_id}");
        }
        if state.files_with_background_budget.remove(media_file_id) {
            self.background_file_budget.add_permits(1);
        }
        state.preempted_files.remove(media_file_id);
        state.active_passes_per_file.remove(media_file_id);
    }

    /// Takes on no more passes, gives the ones that are queued or running `wait` to end, and
    /// interrupts what is still running after that.
    pub async fn shut_down(&self, wait: Duration) {
        self.shut_down.store(true, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let busy = self.state().active_generations.values().any(|pass| !pass.is_done());
            if !busy {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                for pass in self.state().running_passes.values() {
                    pass.interrupt_if_running();
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.pass_pool.close();
    }
}

fn remove_if_same(state: &mut State, key: &str, handle: &PassHandle) {
    if state.active_generations.get(key).is_some_and(|current| current.same(handle)) {
        state.active_generations.remove(key);
    }
}
