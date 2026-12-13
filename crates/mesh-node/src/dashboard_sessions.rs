//! The dashboard's signed-in sessions.
//!
//! A session is a random id the browser keeps in a cookie. The node keeps
//! the ids that are valid and when each ends, in memory only: a restart of
//! the node signs everyone out, which is what an operator who restarts it
//! after a change expects anyway.

use std::collections::HashMap;
use std::sync::Mutex;

/// How long a session lasts, however busy it is. A week means an operator
/// who checks in now and then signs in about once a week, and a stolen
/// cookie stops working on its own.
pub(crate) const SESSION_SECONDS: u64 = 7 * 24 * 60 * 60;

/// The sessions that are valid, by id.
#[derive(Default)]
pub(crate) struct Sessions {
    ends_at: Mutex<HashMap<String, u64>>,
}

impl Sessions {
    /// Starts a session at `now` and returns its id.
    pub(crate) fn start(&self, now: u64) -> String {
        // Unguessable: 256 random bits, so a session can only be had by
        // signing in or by stealing the cookie.
        let mut bytes = [0u8; 32];
        // A node that cannot draw randomness cannot make safe ids either.
        getrandom::fill(&mut bytes).expect("the operating system's random source works");
        let id = hex::encode(bytes);
        let mut ends_at = self.lock();
        // Only signing in adds a session, so the ones that ended are dropped
        // here and the map holds no more than a week of sign-ins.
        ends_at.retain(|_, end| *end > now);
        ends_at.insert(id.clone(), now + SESSION_SECONDS);
        id
    }

    /// Whether the session `id` is valid at `now`.
    pub(crate) fn is_valid(&self, id: &str, now: u64) -> bool {
        self.lock().get(id).is_some_and(|end| *end > now)
    }

    /// Ends the session `id`, if there is one.
    pub(crate) fn end(&self, id: &str) {
        self.lock().remove(id);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        // Nothing here can panic while the lock is held, so a poisoned lock
        // still holds a consistent map.
        self.ends_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_valid_until_it_ends() {
        let sessions = Sessions::default();

        let id = sessions.start(100);

        assert!(sessions.is_valid(&id, 100));
        assert!(sessions.is_valid(&id, 100 + SESSION_SECONDS - 1));
        assert!(!sessions.is_valid(&id, 100 + SESSION_SECONDS));
    }

    #[test]
    fn a_session_ended_by_sign_out_is_not_valid() {
        let sessions = Sessions::default();
        let id = sessions.start(0);

        sessions.end(&id);

        assert!(!sessions.is_valid(&id, 1));
    }

    #[test]
    fn an_id_nobody_was_given_is_not_valid() {
        let sessions = Sessions::default();
        sessions.start(0);

        assert!(!sessions.is_valid("0123", 1));
    }

    #[test]
    fn every_session_has_an_id_of_its_own() {
        let sessions = Sessions::default();

        assert_ne!(sessions.start(0), sessions.start(0));
    }

    #[test]
    fn starting_a_session_drops_the_ones_that_ended() {
        let sessions = Sessions::default();
        let old = sessions.start(0);

        sessions.start(SESSION_SECONDS + 1);

        assert!(!sessions.ends_at.lock().unwrap().contains_key(&old));
    }
}
