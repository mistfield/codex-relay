//! Allow room to read the history when selecting a transfer destination.
//! An ordinary launch and a native resume have no such reading cost.
use crate::{probe::Row, profiles::natural};
use std::collections::HashSet;

const PREFERRED_SHORT: f64 = 25.;
const PREFERRED_WEEK: f64 = 5.;
pub const LOW_SHORT: f64 = 5.;

#[derive(Clone, Copy, Default)]
pub struct Preference<'a> {
    pub pin: &'a str,
    pub preferred: &'a str,
    pub transfer: bool,
    pub long_history: bool,
}

impl Preference<'_> {
    pub fn low_transfer(self, row: &Row) -> bool {
        self.transfer
            && self.pin.is_empty()
            && self.preferred != row.name()
            && row
                .primary
                .is_some_and(|w| 100. - w.used_percent <= LOW_SHORT)
    }

    pub fn deferred(self, row: &Row) -> bool {
        self.long_history && self.low_transfer(row)
    }

    pub fn ranked<'a>(self, rows: &'a [Row], omit: &HashSet<String>, ts: f64) -> Vec<&'a Row> {
        let mut eligible: Vec<_> = rows
            .iter()
            .filter(|r| {
                r.verified()
                    && !omit.contains(r.name())
                    && (self.pin.is_empty() || r.name() == self.pin)
                    && !self.deferred(r)
            })
            .collect();
        eligible.sort_by(|a, b| {
            let rank = |r: &Row| (r.name() != self.preferred, self.priority(r, ts));
            rank(a)
                .partial_cmp(&rank(b))
                .unwrap()
                .then_with(|| natural(a.name(), b.name()))
        });
        eligible
    }

    fn priority(self, row: &Row, ts: f64) -> (u8, f64, f64, f64) {
        let reset = row.primary.and_then(|w| w.reset()).unwrap_or(f64::INFINITY);
        if self.transfer {
            // A missing window is not a promise of a full quota. Keep
            // single-window accounts usable if no better data is available.
            let left = row.primary.map_or(0., |w| 100. - w.used_percent);
            let week = row.secondary.map_or(0., |w| 100. - w.used_percent);
            return if self.low_transfer(row) {
                (3, -left, -week, reset)
            } else if week < PREFERRED_WEEK {
                (2, -week, -left, reset)
            } else if left < PREFERRED_SHORT {
                (1, -left, -week, reset)
            } else {
                (0, reset, -week, -left)
            };
        }

        // Keep the existing fresh-launch order, including idle windows
        // whose reset moves with the clock.
        let left = 100. - row.primary.unwrap_or_default().used_percent;
        let week = 100. - row.secondary.unwrap_or_default().used_percent;
        let span = row
            .primary
            .and_then(|w| w.window_duration_mins)
            .filter(|t| *t > 0.)
            .unwrap_or(300.);
        let group = if left < 3. || week < 2. { 2 } else { 0 };
        if left < 100. || reset - ts < (span - 2.) * 60. {
            (group, reset, -week, 0.)
        } else {
            let weekly_reset = row
                .secondary
                .and_then(|w| w.reset())
                .unwrap_or(f64::INFINITY);
            (group + 1, -week, weekly_reset, 0.)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::sample;

    fn account(name: &str, left: f64, week: f64, reset: f64) -> Row {
        let mut row = sample(name, 100. - left, 100. - week);
        row.primary.as_mut().unwrap().resets_at = Some(reset);
        row
    }

    const TRANSFER: Preference<'static> = Preference {
        pin: "",
        preferred: "",
        transfer: true,
        long_history: false,
    };

    fn order<'a>(request: Preference<'_>, rows: &'a [Row]) -> Vec<&'a str> {
        request
            .ranked(rows, &HashSet::new(), 10.)
            .into_iter()
            .map(Row::name)
            .collect()
    }

    #[test]
    fn transfers_favor_an_early_reset_only_with_enough_quota() {
        let rows = [
            account("8", 4., 22., 100.),
            account("14", 98., 37., 118.),
            account("5", 25., 5., 115.),
            account("2", 24., 99., 101.),
            account("4", 6., 46., 90.),
            account("6", 95., 4., 80.),
            account("9", 5., 99., 75.),
            account("3", 100., 0., 60.),
            account("7", 0., 100., 50.),
        ];
        assert_eq!(order(TRANSFER, &rows), ["5", "14", "2", "4", "6", "9", "8"]);
        let long = Preference {
            long_history: true,
            ..TRANSFER
        };
        assert_eq!(order(long, &rows), ["5", "14", "2", "4", "6"]);
        assert_eq!(order(Preference { pin: "8", ..long }, &rows), ["8"]);
        assert_eq!(
            order(
                Preference {
                    preferred: "9",
                    ..long
                },
                &rows
            )[0],
            "9"
        );
    }

    #[test]
    fn a_weekly_preference_never_blocks_an_otherwise_available_account() {
        let mut rows = [
            account("1", 80., 4., 80.),
            account("2", 75., 1., 70.),
            account("3", 40., 5., 200.),
        ];
        let long = Preference {
            long_history: true,
            ..TRANSFER
        };
        assert_eq!(order(long, &rows), ["3", "1", "2"]);
        rows[0].primary = None;
        rows[1].secondary = None;
        assert_eq!(order(long, &rows), ["3", "1", "2"]);
    }

    #[test]
    fn fresh_chats_keep_their_old_order_and_a_short_handoff_can_use_the_last_percent() {
        let rows = [account("8", 4., 22., 100.), account("14", 98., 37., 118.)];
        assert_eq!(order(Preference::default(), &rows), ["8", "14"]);
        assert_eq!(order(TRANSFER, &rows), ["14", "8"]);
        assert_eq!(order(TRANSFER, &[account("1", 1., 6., 100.)]), ["1"]);
    }
}
