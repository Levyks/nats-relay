//! Counts attempts to prove a password, in a table that cannot grow without end.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(5 * 60);
const ENTRIES: usize = 10_000;

#[derive(Default)]
pub(crate) struct Limiter(Mutex<HashMap<String, (Instant, u32)>>);

impl Limiter {
    /// Counts one attempt under `key`, and says whether there may be that many in
    /// one window of five minutes. If not, how long to wait.
    pub fn attempt(&self, key: String, most: u32, now: Instant) -> Result<(), Duration> {
        let mut table = self.0.lock().unwrap();
        if table.len() >= ENTRIES && !table.contains_key(&key) {
            table.retain(|_, (since, _)| now.duration_since(*since) < WINDOW);
            // Still full: the one with the fewest attempts makes room, so that a
            // flood of new names does not wash away the count of a guessed one.
            if table.len() >= ENTRIES
                && let Some(least) = table
                    .iter()
                    .min_by_key(|(_, (since, count))| (*count, *since))
                    .map(|(key, _)| key.clone())
            {
                table.remove(&least);
            }
        }
        let entry = table.entry(key).or_insert((now, 0));
        if now.duration_since(entry.0) >= WINDOW {
            *entry = (now, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        if entry.1 > most {
            Err(WINDOW - now.duration_since(entry.0))
        } else {
            Ok(())
        }
    }

    pub fn clear(&self, key: &str) {
        self.0.lock().unwrap().remove(key);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_stops_after_so_many_and_starts_again() {
        let limiter = Limiter::default();
        let now = Instant::now();
        for _ in 0..3 {
            assert!(limiter.attempt("a".into(), 3, now).is_ok());
        }
        assert!(limiter.attempt("a".into(), 3, now).is_err());
        assert!(limiter.attempt("b".into(), 3, now).is_ok());
        assert!(limiter.attempt("a".into(), 3, now + WINDOW).is_ok());
    }

    #[test]
    fn a_flood_of_names_stays_bounded_and_does_not_free_a_guessed_one() {
        let limiter = Limiter::default();
        let now = Instant::now();
        for _ in 0..4 {
            let _ = limiter.attempt("admin".into(), 3, now);
        }
        for i in 0..ENTRIES + 200 {
            let _ = limiter.attempt(format!("name{i}"), 3, now);
        }
        assert!(limiter.len() <= ENTRIES);
        assert!(limiter.attempt("admin".into(), 3, now).is_err());
    }
}
