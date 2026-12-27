//! Rates from the counters of the servers, and what was seen of them.

use relay_api::Time;
use relay_api::monitor::{Sample, Server};
use std::collections::{HashMap, VecDeque};

/// One sample every two seconds for an hour, then one a minute for a day.
const FINE: usize = 1800;
const COARSE: usize = 1440;
const MINUTE: i64 = 60_000;
/// After a longer silence of a server its counters are only a new start.
const GAP: i64 = 30_000;

#[derive(Debug, Clone, Copy)]
struct Counters {
    values: [u64; 4],
    started: Time,
    at: Time,
}

/// Turns counters that only grow into rates, and notices when they started anew.
#[derive(Debug, Default)]
pub(crate) struct Meter(HashMap<String, Counters>);

impl Meter {
    /// The rates since the last time each server answered. `None` when no server
    /// answered twice, or all of them restarted.
    pub fn read(&mut self, at: Time, servers: &[Server]) -> Option<Sample> {
        let mut sum = [0.0; 4];
        let mut any = false;
        for server in servers {
            let now = Counters {
                values: [
                    server.in_msgs,
                    server.out_msgs,
                    server.in_bytes,
                    server.out_bytes,
                ],
                started: server.started,
                at,
            };
            let Some(before) = self.0.insert(server.id.clone(), now) else {
                continue;
            };
            let ms = at.0 - before.at.0;
            let restarted = now.started != before.started
                || now.values.iter().zip(before.values).any(|(n, b)| *n < b);
            if restarted || ms <= 0 || ms > GAP {
                continue;
            }
            any = true;
            for (i, total) in sum.iter_mut().enumerate() {
                *total += (now.values[i] - before.values[i]) as f64 * 1000.0 / ms as f64;
            }
        }
        any.then_some(Sample {
            at,
            in_msgs: sum[0],
            out_msgs: sum[1],
            in_bytes: sum[2],
            out_bytes: sum[3],
        })
    }
}

/// The mean of some samples, at the time of the last one.
fn mean(samples: &[Sample]) -> Option<Sample> {
    let last = samples.last()?;
    let n = samples.len() as f64;
    let of = |get: fn(&Sample) -> f64| samples.iter().map(get).sum::<f64>() / n;
    Some(Sample {
        at: last.at,
        in_msgs: of(|s| s.in_msgs),
        out_msgs: of(|s| s.out_msgs),
        in_bytes: of(|s| s.in_bytes),
        out_bytes: of(|s| s.out_bytes),
    })
}

#[derive(Debug, Default)]
pub(crate) struct History {
    fine: VecDeque<Sample>,
    coarse: VecDeque<Sample>,
    /// Those of the minute that is not over yet.
    minute: Vec<Sample>,
}

impl History {
    pub fn push(&mut self, sample: Sample) {
        if let Some(first) = self.minute.first()
            && sample.at.0 / MINUTE != first.at.0 / MINUTE
        {
            if let Some(mean) = mean(&self.minute) {
                push_bounded(&mut self.coarse, mean, COARSE);
            }
            self.minute.clear();
        }
        self.minute.push(sample);
        push_bounded(&mut self.fine, sample, FINE);
    }

    /// The samples of the last `minutes`, oldest first, at most `points` of them.
    pub fn read(&self, now: Time, minutes: u32, points: u32) -> Vec<Sample> {
        let from = now.0 - i64::from(minutes.min(24 * 60)) * MINUTE;
        let points = points.clamp(1, 2000) as usize;
        // Where the fine samples no longer reach back far enough, the coarse do.
        let fine_from = self.fine.front().map_or(i64::MAX, |s| s.at.0);
        let older = self.coarse.iter().filter(|s| s.at.0 < fine_from);
        let all: Vec<Sample> = older
            .chain(&self.fine)
            .filter(|s| s.at.0 >= from)
            .copied()
            .collect();
        let size = all.len().div_ceil(points).max(1);
        all.chunks(size).filter_map(mean).collect()
    }
}

fn push_bounded<T>(queue: &mut VecDeque<T>, item: T, limit: usize) {
    if queue.len() == limit {
        queue.pop_front();
    }
    queue.push_back(item);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::monitor::parse;
    use serde_json::json;

    fn server(id: &str, start: &str, msgs: u64) -> Server {
        parse::server(&json!({"server_id": id, "start": start, "in_msgs": msgs,
                              "out_msgs": msgs * 2, "in_bytes": msgs * 10, "out_bytes": 0}))
    }

    #[test]
    fn rates_across_a_restart() {
        let (a, b) = ("2026-01-01T00:00:00Z", "2026-01-01T01:00:00Z");
        let mut meter = Meter::default();
        assert!(
            meter
                .read(Time(0), &[server("A", a, 100), server("B", a, 0)])
                .is_none()
        );
        let rates = meter
            .read(Time(2000), &[server("A", a, 300), server("B", a, 20)])
            .unwrap();
        assert_eq!(
            (rates.in_msgs, rates.out_msgs, rates.in_bytes),
            (110.0, 220.0, 1100.0)
        );
        // A restarted: only B counts.
        let rates = meter
            .read(Time(4000), &[server("A", b, 5), server("B", a, 40)])
            .unwrap();
        assert_eq!(rates.in_msgs, 10.0);
        let rates = meter.read(Time(6000), &[server("A", b, 25)]).unwrap();
        assert_eq!(rates.in_msgs, 10.0);
        // Counters that go backwards without a new start time are one too.
        assert!(meter.read(Time(8000), &[server("A", b, 1)]).is_none());
    }

    #[test]
    fn history_thins_and_stays_bounded() {
        let mut history = History::default();
        let hours = 3;
        for i in 0..hours * 1800 {
            history.push(Sample {
                at: Time(i * 2000),
                in_msgs: 1.0,
                out_msgs: 2.0,
                in_bytes: 3.0,
                out_bytes: 4.0,
            });
        }
        let now = Time(hours * 3_600_000);
        assert_eq!(history.fine.len(), FINE);
        let minutes = history.read(now, 10, 1000);
        assert_eq!(minutes.len(), 300);
        let all = history.read(now, 24 * 60, 2000);
        // Two hours of minutes and one of seconds.
        assert!(all.len() > 900 && all.len() <= 2000, "{}", all.len());
        assert!(all.windows(2).all(|w| w[0].at < w[1].at));
        assert!(history.read(now, 24 * 60, 10).len() <= 10);
        assert_eq!(all[0].out_msgs, 2.0);
    }
}
