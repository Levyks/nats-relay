//! Walking a stream towards older messages.
//!
//! NATS can jump forward over missing sequences ("the next message at or after this
//! one") and not backwards. So a window of sequences below what has been seen is read
//! forwards: it is widened while it turns out empty or thin, and narrowed while it
//! holds more than one request brings. A gap of 500 million deleted messages costs a
//! few dozen requests, and a stream without gaps one request a page, however long it
//! is. The deletion list of the stream is not asked for, as it grows with the gaps,
//! and no consumer is made, which would have to be cleaned up again.

/// What has a sequence.
pub(super) trait Numbered {
    fn seq(&self) -> u64;
}

impl Numbered for u64 {
    fn seq(&self) -> u64 {
        *self
    }
}

pub(super) struct Backwards<T> {
    /// The oldest sequence of the stream.
    first: u64,
    /// Everything from here on has been handed out.
    end: u64,
    /// The bottom of the window.
    low: u64,
    /// Where the next request starts.
    next: u64,
    /// How many messages one request brings.
    batch: usize,
    held: Vec<T>,
}

impl<T: Numbered> Backwards<T> {
    /// Messages below `end`, newest first.
    pub fn new(first: u64, end: u64, batch: usize) -> Self {
        let batch = batch.max(1);
        let low = end.saturating_sub(batch as u64).max(first);
        Self {
            first,
            end,
            low,
            next: low,
            batch,
            held: Vec::new(),
        }
    }

    /// Ask for up to the batch from this sequence on, or stop: nothing is older.
    pub fn ask(&self) -> Option<u64> {
        (self.end > self.first).then_some(self.next)
    }

    fn window(&mut self, width: u64) {
        self.low = self.end.saturating_sub(width).max(self.first);
        self.next = self.low;
        self.held.clear();
    }

    /// The answer to the last question, oldest first, and whether messages follow
    /// them. Gives the messages of a window that is complete, newest first.
    pub fn answer(&mut self, messages: Vec<T>, more: bool) -> Option<Vec<T>> {
        let mut reached = !more || messages.is_empty();
        for message in messages {
            if message.seq() >= self.end {
                reached = true;
                break;
            }
            self.held.push(message);
        }
        let last = self.held.last().map(Numbered::seq);
        reached |= last.is_some_and(|last| last + 1 >= self.end);
        let width = self.end - self.low;
        if reached {
            let mut found = std::mem::take(&mut self.held);
            found.reverse();
            self.end = self.low;
            let thin = found.len() < self.batch / 2;
            let width = if thin {
                width.saturating_mul(4)
            } else {
                width
            };
            self.window(width.max(self.batch as u64));
            Some(found)
        } else if width > self.batch as u64 {
            self.window((width / 2).max(self.batch as u64));
            None
        } else {
            // A window this narrow is cut only by the size of its bodies: read on.
            self.next = last.map_or(self.next, |last| last + 1);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;

    /// A stream of these ranges of sequences.
    fn fetch(ranges: &[Range<u64>], from: u64, batch: usize) -> (Vec<u64>, bool) {
        let mut all = ranges
            .iter()
            .flat_map(|r| r.start.max(from)..r.end.max(from))
            .peekable();
        let mut found = Vec::new();
        while found.len() < batch {
            match all.next() {
                Some(seq) => found.push(seq),
                None => break,
            }
        }
        let more = all.peek().is_some();
        (found, more)
    }

    /// The newest `want` messages, and how many requests it took.
    fn newest(ranges: &[Range<u64>], want: usize, batch: usize) -> (Vec<u64>, usize) {
        let first = ranges.first().map_or(1, |r| r.start);
        let end = ranges.last().map_or(1, |r| r.end);
        let mut walk = Backwards::new(first, end, batch);
        let (mut found, mut requests) = (Vec::new(), 0);
        while found.len() < want {
            let Some(from) = walk.ask() else { break };
            requests += 1;
            assert!(requests < 1000, "it does not end");
            let (messages, more) = fetch(ranges, from, batch);
            found.extend(walk.answer(messages, more).into_iter().flatten());
        }
        found.truncate(want);
        (found, requests)
    }

    #[test]
    fn a_dense_stream_of_any_length_takes_one_request() {
        for end in [501, 500_000_001] {
            let (found, requests) = newest(&[1..end], 100, 100);
            assert_eq!(found, (end - 100..end).rev().collect::<Vec<_>>());
            assert_eq!(requests, 1, "{end}");
        }
    }

    #[test]
    fn millions_of_deleted_messages_are_jumped_over() {
        let ranges = [1..51, 400_000_000..400_000_003];
        let (found, requests) = newest(&ranges, 20, 10);
        let mut expected = vec![400_000_002, 400_000_001, 400_000_000];
        expected.extend((34..51).rev());
        assert_eq!(found, expected);
        assert!(requests < 120, "{requests}");
    }

    #[test]
    fn many_small_gaps_and_everything_else_come_out_in_order() {
        let ranges: Vec<Range<u64>> = (0..200).map(|i| i * 1000 + 5..i * 1000 + 8).collect();
        let (found, _) = newest(&ranges, 10_000, 7);
        let mut expected: Vec<u64> = ranges.iter().cloned().flatten().collect();
        expected.reverse();
        assert_eq!(found, expected);
    }

    #[test]
    fn answers_cut_short_are_read_on() {
        // As when the bodies are large: fewer than asked for, and more to come.
        let ranges = [1..30_u64];
        let mut walk = Backwards::new(1, 30, 10);
        let mut found: Vec<u64> = Vec::new();
        while let Some(from) = walk.ask() {
            let (messages, more) = fetch(&ranges, from, 3);
            found.extend(walk.answer(messages, more).into_iter().flatten());
        }
        assert_eq!(found, (1..30).rev().collect::<Vec<_>>());
    }

    #[test]
    fn an_empty_stream_asks_nothing() {
        assert_eq!(Backwards::<u64>::new(1, 1, 10).ask(), None);
    }
}
