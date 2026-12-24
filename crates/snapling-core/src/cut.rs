//! What stays of a recording after the trims: the window between In and Out minus the cut pieces.

#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub duration: f64,
    pub in_s: f64,
    pub out_s: f64,
    pub removed: Vec<(f64, f64)>,
    /// Sorted points that divide what stays into pieces.
    pub splits: Vec<f64>,
    pub speed: f64,
}

impl Edit {
    pub fn new(duration: f64) -> Self {
        Self {
            duration,
            in_s: 0.0,
            out_s: duration,
            removed: Vec::new(),
            splits: Vec::new(),
            speed: 1.0,
        }
    }

    /// Sorted, non-touching pieces to keep; empty ones are dropped.
    pub fn keep_ranges(&self) -> Vec<(f64, f64)> {
        let end = self.out_s.min(self.duration);
        let mut at = self.in_s.max(0.0);
        let mut cuts: Vec<(f64, f64)> = self
            .removed
            .iter()
            .map(|&(a, b)| (a.min(b), a.max(b)))
            .collect();
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out = Vec::new();
        for (a, b) in cuts {
            if a > at {
                out.push((at, a.min(end)));
            }
            at = at.max(b);
        }
        out.push((at, end));
        out.retain(|r| r.1 - r.0 > 1e-3);
        out
    }

    /// The kept ranges, divided at the splits.
    pub fn pieces(&self) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        for (mut a, b) in self.keep_ranges() {
            for &s in &self.splits {
                if s > a && s < b {
                    out.push((a, s));
                    a = s;
                }
            }
            out.push((a, b));
        }
        out
    }

    /// Divides the piece under `at`; `false` outside the pieces or too close to an end.
    pub fn split(&mut self, at: f64) -> bool {
        let inside = self
            .pieces()
            .iter()
            .any(|&(a, b)| at - a > 0.05 && b - at > 0.05);
        if inside {
            self.splits.push(at);
            self.splits.sort_by(f64::total_cmp);
        }
        inside
    }

    /// Cuts out the piece under `at`; `false` when there is none.
    pub fn remove_piece(&mut self, at: f64) -> bool {
        let piece = self.pieces().into_iter().find(|&(a, b)| at >= a && at < b);
        self.removed.extend(piece);
        piece.is_some()
    }

    /// Moves the start to `at`, before the end; `false` when nothing would stay.
    pub fn set_in(&mut self, at: f64) -> bool {
        self.trim(at.min(self.out_s - 0.1).max(0.0), self.out_s)
    }

    /// Moves the end to `at`, after the start; `false` when nothing would stay.
    pub fn set_out(&mut self, at: f64) -> bool {
        self.trim(self.in_s, at.max(self.in_s + 0.1).min(self.duration))
    }

    fn trim(&mut self, from: f64, to: f64) -> bool {
        let was = std::mem::replace(&mut self.in_s, from);
        let end = std::mem::replace(&mut self.out_s, to);
        let stays = self.keep_ranges().iter().any(|r| r.1 - r.0 > 0.05);
        if !stays {
            (self.in_s, self.out_s) = (was, end);
        }
        stays
    }

    /// Where playback goes from `at` in `dt` seconds: removed parts are jumped over; `false` once
    /// the end of the last kept range is reached.
    pub fn advance(&self, at: f64, dt: f64) -> (f64, bool) {
        let (mut at, mut left) = (at, dt * self.speed);
        for (a, b) in self.keep_ranges() {
            if at >= b {
                continue;
            }
            at = at.max(a);
            if left < b - at {
                return (at + left, true);
            }
            left -= b - at;
            at = b;
        }
        (at, false)
    }

    /// Marks (seconds of the source) that survive the trims, as seconds of the result.
    pub fn map_marks(&self, marks: &[f64]) -> Vec<f64> {
        let speed = self.speed.max(0.1);
        let mut out = Vec::new();
        let mut before = 0.0;
        for (a, b) in self.keep_ranges() {
            out.extend(
                marks
                    .iter()
                    .filter(|m| **m >= a && **m <= b)
                    .map(|m| (before + m - a) / speed),
            );
            before += b - a;
        }
        out
    }

    pub fn output_seconds(&self) -> f64 {
        self.keep_ranges().iter().map(|r| r.1 - r.0).sum::<f64>() / self.speed.max(0.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(i: f64, o: f64, removed: &[(f64, f64)]) -> Edit {
        Edit {
            in_s: i,
            out_s: o,
            removed: removed.to_vec(),
            ..Edit::new(20.0)
        }
    }

    #[test]
    fn marks_follow_the_cuts() {
        let e = Edit {
            speed: 2.0,
            ..edit(2.0, 18.0, &[(5.0, 8.0)])
        };
        assert_eq!(e.map_marks(&[1.0, 4.0, 6.0, 9.0, 19.0]), [1.0, 2.0]);
    }

    #[test]
    fn untouched_keeps_everything() {
        assert_eq!(Edit::new(20.0).keep_ranges(), [(0.0, 20.0)]);
    }

    #[test]
    fn cuts_are_sorted_merged_and_clamped() {
        let e = edit(
            1.0,
            30.0,
            &[(10.0, 12.0), (3.0, 5.0), (4.0, 6.0), (19.0, 40.0)],
        );
        assert_eq!(e.keep_ranges(), [(1.0, 3.0), (6.0, 10.0), (12.0, 19.0)]);
    }

    #[test]
    fn empty_pieces_vanish() {
        assert_eq!(edit(0.0, 5.0, &[(0.0, 2.0), (2.0, 5.0)]).keep_ranges(), []);
        assert_eq!(edit(5.0, 5.0, &[]).keep_ranges(), []);
    }

    #[test]
    fn pieces_split_and_go() {
        let mut e = edit(0.0, 20.0, &[(5.0, 8.0)]);
        assert!(e.split(12.0) && e.split(2.0));
        assert!(!e.split(6.0) && !e.split(12.0));
        assert_eq!(
            e.pieces(),
            [(0.0, 2.0), (2.0, 5.0), (8.0, 12.0), (12.0, 20.0)]
        );
        assert_eq!(e.keep_ranges(), [(0.0, 5.0), (8.0, 20.0)]);
        assert!(e.remove_piece(9.0) && !e.remove_piece(6.0));
        assert_eq!(e.keep_ranges(), [(0.0, 5.0), (12.0, 20.0)]);
    }

    #[test]
    fn trims_that_keep_nothing_are_refused() {
        let mut e = edit(0.0, 20.0, &[(5.0, 20.0)]);
        assert!(!e.set_in(6.0));
        assert_eq!(e.in_s, 0.0);
        assert!(e.set_in(2.0) && e.set_out(4.0));
        assert_eq!(e.keep_ranges(), [(2.0, 4.0)]);
        let mut e = edit(0.0, 20.0, &[(0.0, 5.0)]);
        assert!(!e.set_out(3.0));
        assert_eq!(e.keep_ranges(), [(5.0, 20.0)]);
    }

    #[test]
    fn playback_jumps_cuts_and_stops() {
        let mut e = edit(2.0, 18.0, &[(5.0, 8.0)]);
        assert_eq!(e.advance(0.0, 1.0), (3.0, true));
        assert_eq!(e.advance(4.5, 1.0), (8.5, true));
        assert_eq!(e.advance(17.5, 1.0), (18.0, false));
        e.speed = 2.0;
        assert_eq!(e.advance(3.0, 0.5), (4.0, true));
    }

    #[test]
    fn output_follows_speed() {
        let mut e = edit(0.0, 20.0, &[(10.0, 20.0)]);
        assert_eq!(e.output_seconds(), 10.0);
        e.speed = 2.0;
        assert_eq!(e.output_seconds(), 5.0);
    }
}
