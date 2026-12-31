//! Composer drafts cleared for a machinery turn, and typed back after it. The pool sets each aside
//! where its terminal is, so a restart loses none. One that cannot (shim `cleat-draft-set-aside`)
//! leaves the text only here, in memory: a person's half-written input is not replicated state.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use tracing::{debug, info, warn};

use crate::{DraftClear, TerminalPool, TerminalSubmission};

/// How long a turn's composer is given to be drawn empty once the turn is submitted, before drafts
/// are typed back. One that takes longer has them back at the next look at the session.
const TURN_LEAVES_COMPOSER: Duration = Duration::from_secs(1);

/// The drafts of each session on their way through a turn.
#[derive(Debug, Default)]
pub struct ComposerDrafts {
    /// Drafts cleared by a pool that cannot keep them, and not yet typed back.
    held: Mutex<HashMap<String, Vec<String>>>,
    /// The sessions whose pool holds drafts set aside for a turn, not typed back yet.
    set_aside: Mutex<HashSet<String>>,
    /// Held for each session whose composer is being written: a turn sent while a draft is typed back
    /// could still read the composer as empty, and submit both.
    writing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl ComposerDrafts {
    /// Submit a turn over an abandoned draft: clear exactly it under the controller guard, submit
    /// the turn, then type every draft kept for the session back without submitting. One that cannot
    /// be typed back stays kept: by the pool until [`Self::restore_set_aside`] can, or here until the
    /// session's next turn.
    ///
    /// Reading or clearing the draft writes no input, so its failures are
    /// refusals: `draft-changed` when the composer moved under the guard,
    /// `draft-unavailable` when the pool could not read or clear it.
    pub async fn guarded_deliver(
        &self,
        pool: &dyn TerminalPool,
        session: &str,
        text: &str,
        key: &str,
    ) -> Result<TerminalSubmission, String> {
        let _writing = self.writing(session).lock_owned().await;
        let mut set_aside = false;
        match pool.abandoned_draft(session).await {
            Ok(None) => {}
            Ok(Some(draft)) => {
                self.hold(session, draft.clone());
                let cleared = pool.clear_draft(session, &draft).await;
                if cleared != Ok(DraftClear::Cleared) {
                    // The pool has it, or it is still in the composer, or newer input replaced it.
                    self.release(session, &draft);
                }
                let chars = draft.chars().count();
                match cleared {
                    Ok(DraftClear::SetAside) => {
                        info!(%session, chars, "abandoned composer draft set aside in its session for a turn");
                        set_aside = true;
                    }
                    Ok(DraftClear::Cleared) => info!(%session, chars, "abandoned composer draft held in memory for a turn"),
                    Ok(DraftClear::Changed) => {
                        return Ok(TerminalSubmission::Refused("draft-changed: composer changed before guarded clear".into()));
                    }
                    Err(error) => return Ok(TerminalSubmission::Refused(format!("draft-unavailable: {error}"))),
                }
            }
            Err(error) => return Ok(TerminalSubmission::Refused(format!("draft-unavailable: {error}"))),
        }
        let submission = pool.guarded_deliver(session, text, key).await;
        if set_aside {
            self.type_back(pool, session, TURN_LEAVES_COMPOSER).await;
        }
        self.restore(pool, session).await;
        submission
    }

    /// The pool holds drafts set aside for `session`.
    pub fn is_set_aside(&self, session: &str) {
        self.set_aside().insert(session.to_owned());
    }

    /// Type back what the pool has set aside for `session`, if it has, unless a turn is being
    /// submitted to it, which does so itself.
    pub async fn restore_set_aside(&self, pool: &dyn TerminalPool, session: &str) {
        if !self.set_aside().contains(session) {
            return;
        }
        if let Ok(_writing) = self.writing(session).try_lock_owned() {
            self.type_back(pool, session, Duration::ZERO).await;
        }
    }

    async fn type_back(&self, pool: &dyn TerminalPool, session: &str, settle: Duration) {
        match pool.restore_drafts(session, settle).await {
            Ok(()) => {
                self.set_aside().remove(session);
                info!(%session, "composer drafts set aside for a turn typed back");
            }
            // Expected for as long as someone uses the composer.
            Err(error) => {
                self.set_aside().insert(session.to_owned());
                debug!(%session, %error, "composer drafts not typed back; they stay set aside");
            }
        }
    }

    fn set_aside(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.set_aside.lock().expect("drafts set aside lock poisoned")
    }

    fn writing(&self, session: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut writing = self.writing.lock().expect("written composers lock poisoned");
        writing.retain(|_, held| Arc::strong_count(held) > 1);
        Arc::clone(writing.entry(session.to_owned()).or_default())
    }

    /// The drafts held in memory for a session, oldest first.
    pub fn held(&self, session: &str) -> Vec<String> {
        self.held.lock().expect("composer drafts lock poisoned").get(session).cloned().unwrap_or_default()
    }

    fn hold(&self, session: &str, draft: String) {
        let mut held = self.held.lock().expect("composer drafts lock poisoned");
        let drafts = held.entry(session.to_string()).or_default();
        if !drafts.contains(&draft) {
            drafts.push(draft);
        }
    }

    fn release(&self, session: &str, draft: &str) {
        let mut held = self.held.lock().expect("composer drafts lock poisoned");
        if let Some(drafts) = held.get_mut(session) {
            drafts.retain(|held| held != draft);
            if drafts.is_empty() {
                held.remove(session);
            }
        }
    }

    async fn restore(&self, pool: &dyn TerminalPool, session: &str) {
        for draft in self.held(session) {
            match pool.type_without_submit(session, &draft).await {
                Ok(()) => {
                    info!(%session, chars = draft.chars().count(), "composer draft typed back");
                    self.release(session, &draft);
                }
                Err(error) => {
                    warn!(%session, %error, chars = draft.chars().count(), "composer draft not typed back; held for the next turn");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;

    use super::*;
    use crate::{TerminalEnvVars, TerminalSession, TerminalSessionTag};

    #[derive(Default)]
    struct Composer {
        value: Mutex<String>,
        clear_refused: bool,
        /// What the pool keeps; None for one that cannot.
        set_aside: Option<Mutex<Vec<String>>>,
        typing_refused: Mutex<bool>,
        log: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl TerminalPool for Composer {
        async fn follow(&self, _find: crate::feed::FindSocket) -> crate::feed::SessionFeed {
            unreachable!("only its composer is used")
        }
        async fn abandoned_draft(&self, _session: &str) -> Result<Option<String>, String> {
            let value = self.value.lock().unwrap().clone();
            Ok((!value.is_empty()).then_some(value))
        }
        async fn clear_draft(&self, _session: &str, draft: &str) -> Result<DraftClear, String> {
            let mut value = self.value.lock().unwrap();
            if self.clear_refused || *value != draft {
                return Ok(DraftClear::Changed);
            }
            value.clear();
            let Some(kept) = &self.set_aside else { return Ok(DraftClear::Cleared) };
            kept.lock().unwrap().push(draft.into());
            Ok(DraftClear::SetAside)
        }
        async fn restore_drafts(&self, _session: &str, _settle: Duration) -> Result<(), String> {
            let mut kept = self.set_aside.as_ref().expect("a pool that keeps drafts").lock().unwrap();
            let mut value = self.value.lock().unwrap();
            if *self.typing_refused.lock().unwrap() || !value.is_empty() {
                return Err("not-matched: composer not empty".into());
            }
            for draft in kept.drain(..) {
                value.push_str(&draft);
                self.log.lock().unwrap().push(format!("type {draft}"));
            }
            Ok(())
        }
        async fn guarded_deliver(&self, _session: &str, text: &str, _key: &str) -> Result<TerminalSubmission, String> {
            if !self.value.lock().unwrap().is_empty() {
                return Ok(TerminalSubmission::Refused("not-matched: composer not empty".into()));
            }
            self.log.lock().unwrap().push(format!("submit {text}"));
            Ok(TerminalSubmission::Submitted { keyed: false })
        }
        async fn type_without_submit(&self, _session: &str, text: &str) -> Result<(), String> {
            if *self.typing_refused.lock().unwrap() {
                return Err("controller-active: controller input is not idle".into());
            }
            self.value.lock().unwrap().push_str(text);
            self.log.lock().unwrap().push(format!("type {text}"));
            Ok(())
        }
        async fn list_sessions(&self) -> Result<Vec<TerminalSession>, String> {
            Ok(Vec::new())
        }
        async fn ensure_session(
            &self,
            _: &str,
            _: &str,
            _: &ExecutionEnvironmentPath,
            _: &TerminalEnvVars,
            _: &[TerminalSessionTag],
        ) -> Result<(), String> {
            Ok(())
        }
        async fn kill_session(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn composer(value: &str) -> Composer {
        Composer { value: Mutex::new(value.into()), ..Default::default() }
    }

    // A pool that keeps the draft leaves none in memory, whether or not it can type it back then.
    // One it could not is typed back at a later look at the session, never over other text.
    #[tokio::test]
    async fn a_draft_the_pool_set_aside_is_typed_back_once_it_can_be() {
        let pool = Composer { set_aside: Some(Mutex::default()), ..composer("half a thought") };
        *pool.typing_refused.lock().unwrap() = true;
        let drafts = ComposerDrafts::default();
        drafts.guarded_deliver(&pool, "agent", "turn", "k").await.unwrap();
        assert!(drafts.held("agent").is_empty());
        *pool.typing_refused.lock().unwrap() = false;
        *pool.value.lock().unwrap() = "something else".into();
        drafts.restore_set_aside(&pool, "agent").await;
        assert_eq!(*pool.value.lock().unwrap(), "something else");
        pool.value.lock().unwrap().clear();
        let submitting = drafts.writing("agent").try_lock_owned().expect("nothing is being written");
        drafts.restore_set_aside(&pool, "agent").await;
        assert_eq!(*pool.value.lock().unwrap(), "", "the composer stays clear for a turn being submitted");
        drop(submitting);
        drafts.restore_set_aside(&pool, "agent").await;
        drafts.restore_set_aside(&pool, "agent").await;
        assert_eq!(*pool.log.lock().unwrap(), ["submit turn", "type half a thought"]);
        assert_eq!(*pool.value.lock().unwrap(), "half a thought");
    }

    #[tokio::test]
    async fn a_turn_over_an_abandoned_draft_types_the_draft_back_unsubmitted() {
        let pool = composer("half a thought");
        let drafts = ComposerDrafts::default();
        assert_eq!(drafts.guarded_deliver(&pool, "agent", "turn", "k").await.unwrap(), TerminalSubmission::Submitted { keyed: false });
        assert_eq!(*pool.log.lock().unwrap(), ["submit turn", "type half a thought"]);
        assert_eq!(*pool.value.lock().unwrap(), "half a thought");
        assert!(drafts.held("agent").is_empty());
    }

    #[tokio::test]
    async fn a_composer_that_changes_under_the_guard_is_left_alone() {
        let pool = Composer { clear_refused: true, ..composer("someone typing") };
        let drafts = ComposerDrafts::default();
        let refused = drafts.guarded_deliver(&pool, "agent", "turn", "k").await.unwrap();
        assert!(matches!(refused, TerminalSubmission::Refused(reason) if reason.starts_with("draft-changed:")));
        assert!(pool.log.lock().unwrap().is_empty(), "no turn and no retyping");
        assert!(drafts.held("agent").is_empty());
    }

    #[tokio::test]
    async fn a_draft_that_cannot_be_typed_back_is_held_until_the_next_turn() {
        let pool = composer("half a thought");
        *pool.typing_refused.lock().unwrap() = true;
        let drafts = ComposerDrafts::default();
        assert_eq!(drafts.guarded_deliver(&pool, "agent", "first", "k1").await.unwrap(), TerminalSubmission::Submitted { keyed: false });
        assert_eq!(drafts.held("agent"), ["half a thought"]);
        *pool.typing_refused.lock().unwrap() = false;
        assert_eq!(drafts.guarded_deliver(&pool, "agent", "second", "k2").await.unwrap(), TerminalSubmission::Submitted { keyed: false });
        assert_eq!(*pool.log.lock().unwrap(), ["submit first", "submit second", "type half a thought"]);
        assert!(drafts.held("agent").is_empty());
    }
}
