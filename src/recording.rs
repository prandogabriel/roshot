//! The parts of recording that are plain arithmetic: time, sound mixing and frame sizes. No platform code.

use std::collections::VecDeque;

use crate::model::Rect;

/// Sound is always mixed at this rate, in stereo.
pub const RATE: u32 = 48_000;

/// Turns the computer's clock into a position in the recording, leaving out pauses. All in seconds.
#[derive(Default)]
pub struct Clock {
    start: Option<f64>,
    left_out: f64,
    paused: Option<f64>,
    resumed: f64,
}

impl Clock {
    /// Starts at the first picture.
    pub fn begin(&mut self, now: f64) {
        self.start.get_or_insert(now);
        self.resumed = self.resumed.max(now);
        // Paused before the first picture came: the pause starts with the recording.
        self.paused = self.paused.map(|p| p.max(now));
    }

    pub fn started(&self) -> bool {
        self.start.is_some()
    }

    pub fn pause(&mut self, now: f64) {
        self.paused.get_or_insert(now);
    }

    pub fn resume(&mut self, now: f64) {
        if let Some(p) = self.paused.take() {
            if self.started() {
                self.left_out += (now - p).max(0.0);
            }
            self.resumed = now;
        }
    }

    /// Where something captured at `t` belongs. None if it was captured before the start or in a pause.
    pub fn at(&self, t: f64) -> Option<f64> {
        let start = self.start?;
        let kept = t >= self.resumed && self.paused.is_none_or(|p| t <= p);
        kept.then_some(t - start - self.left_out)
    }

    /// Length of the recording so far.
    pub fn length(&self, now: f64) -> f64 {
        self.start.map_or(0.0, |s| (self.paused.unwrap_or(now) - s - self.left_out).max(0.0))
    }
}

pub type Frame = [f32; 2];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    System = 0,
    Microphone = 1,
}

/// Adds the sound sources together into one track, because many players only play a file's first track.
/// Positions are in frames from the start of the recording.
pub struct Mixer {
    /// Position of the first frame in `mix`.
    base: u64,
    mix: VecDeque<Frame>,
    /// How far each source in use has got.
    reached: [Option<u64>; 2],
}

impl Mixer {
    /// Timestamps wobble a little. Below this difference a source is taken to continue without a gap.
    const WOBBLE: u64 = RATE as u64 / 50;
    /// A source that is this far behind has stopped, and no longer holds the others up.
    const PATIENCE: u64 = RATE as u64 / 2;

    pub fn new(system: bool, microphone: bool) -> Self {
        Self { base: 0, mix: VecDeque::new(), reached: [system.then_some(0), microphone.then_some(0)] }
    }

    pub fn add(&mut self, source: Source, at: u64, sound: &[Frame]) {
        let reached = &mut self.reached[source as usize];
        let at = match *reached {
            Some(r) if r > 0 && r.abs_diff(at) < Self::WOBBLE => r,
            _ => at,
        };
        *reached = Some(at + sound.len() as u64);
        let late = (self.base.saturating_sub(at) as usize).min(sound.len());
        let sound = &sound[late..];
        let from = (at + late as u64).saturating_sub(self.base) as usize;
        if self.mix.len() < from + sound.len() {
            self.mix.resize(from + sound.len(), [0.0; 2]);
        }
        for (out, s) in self.mix.range_mut(from..from + sound.len()).zip(sound) {
            out[0] += s[0];
            out[1] += s[1];
        }
    }

    /// Everything that no source can still add to, as (position, sound). `now` is the current position.
    pub fn take_ready(&mut self, now: u64) -> (u64, Vec<Frame>) {
        let slowest = self.reached.iter().flatten().min().copied().unwrap_or(now);
        self.take(slowest.max(now.saturating_sub(Self::PATIENCE)).min(now))
    }

    /// Everything before `until`, with silence where there was no sound.
    pub fn take(&mut self, until: u64) -> (u64, Vec<Frame>) {
        let at = self.base;
        let count = until.saturating_sub(at) as usize;
        let have = count.min(self.mix.len());
        let mut out: Vec<Frame> = self.mix.drain(..have).map(|f| f.map(limit)).collect();
        out.resize(count, [0.0; 2]);
        self.base += count as u64;
        (at, out)
    }
}

/// Leaves normal levels alone and rounds off peaks, where two loud sources would otherwise crackle.
fn limit(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    if x.abs() <= KNEE {
        return x;
    }
    let room = 1.0 - KNEE;
    x.signum() * (KNEE + room * ((x.abs() - KNEE) / room).tanh())
}

/// Encoders reject very small pictures.
const SMALLEST: f64 = 128.0;

/// What to capture of a display and the size of the video.
#[derive(Debug, PartialEq)]
pub struct Framing {
    /// In points from the top left of the display.
    pub source: Rect,
    /// In pixels, always even because video formats need that.
    pub size: (usize, usize),
}

/// `area` is in points from the bottom left of a display of `w` by `h` points. No area means all of it.
pub fn framing(area: Option<Rect>, w: f64, h: f64, scale: f64) -> Framing {
    // One side, in pixels: position and length within `whole`.
    let side = |from: f64, len: f64, whole: f64| {
        let whole = (whole * scale).round();
        let start = (from * scale).round().clamp(0.0, whole);
        let end = ((from + len) * scale).round().clamp(start, whole);
        let len = ((end - start).max(SMALLEST).min(whole) / 2.0).floor() * 2.0;
        (start.min(whole - len), len)
    };
    let a = area.unwrap_or(Rect::new(0.0, 0.0, w, h));
    let (x, pw) = side(a.x, a.w, w);
    let (y, ph) = side(h - a.y - a.h, a.h, h);
    Framing { source: Rect::new(x / scale, y / scale, pw / scale, ph / scale), size: (pw as usize, ph as usize) }
}

/// H.264 plays everywhere, but hardware encoders stop at 4096 by 2304.
pub fn fits_h264((w, h): (usize, usize)) -> bool {
    w.max(h) <= 4096 && w * h <= 4096 * 2304
}

/// Bits per second that keep text sharp without making files huge.
pub fn bit_rate((w, h): (usize, usize)) -> i64 {
    ((w * h) as i64 * 5).clamp(3_000_000, 45_000_000)
}

/// "0:07", "12:30" or "1:02:03".
pub fn time_label(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, v: f32) -> Vec<Frame> {
        vec![[v, v]; n]
    }

    #[test]
    fn pauses_are_left_out() {
        let mut c = Clock::default();
        assert_eq!(c.at(5.0), None);
        c.begin(10.0);
        assert_eq!(c.at(9.9), None);
        assert_eq!(c.at(12.0), Some(2.0));
        c.pause(13.0);
        assert_eq!(c.at(12.5), Some(2.5)); // Captured before the pause, delivered after it.
        assert_eq!(c.at(14.0), None);
        assert_eq!(c.length(20.0), 3.0);
        c.resume(23.0);
        assert_eq!(c.at(22.0), None);
        assert_eq!(c.at(24.0), Some(4.0));
        assert_eq!(c.length(24.0), 4.0);
    }

    #[test]
    fn a_pause_before_the_first_picture_counts_from_the_start() {
        let mut c = Clock::default();
        c.pause(1.0);
        c.begin(2.0);
        assert_eq!(c.length(5.0), 0.0);
        c.resume(6.0);
        assert_eq!(c.at(7.0), Some(1.0));
    }

    #[test]
    fn sources_are_added_together() {
        let mut m = Mixer::new(true, true);
        m.add(Source::System, 0, &tone(1000, 0.25));
        // Nothing yet: the microphone may still have something to say about this stretch.
        assert_eq!(m.take_ready(1000).1.len(), 0);
        m.add(Source::Microphone, 500, &tone(1000, 0.5));
        let (at, out) = m.take_ready(2000);
        assert_eq!((at, out.len()), (0, 1000));
        assert_eq!((out[499][0], out[500][0]), (0.25, 0.75));
    }

    #[test]
    fn a_silent_source_does_not_hold_the_other_up() {
        let mut m = Mixer::new(true, true);
        m.add(Source::System, 0, &tone(48_000, 0.1));
        let (_, out) = m.take_ready(48_000);
        assert_eq!(out.len(), 24_000);
        // The late sound that no longer fits is dropped, the rest is kept.
        m.add(Source::Microphone, 23_000, &tone(2_000, 0.1));
        let (at, out) = m.take(30_000);
        assert_eq!((at, out.len()), (24_000, 6_000));
        assert_eq!((out[999][0], out[1_000][0]), (0.2, 0.1));
    }

    #[test]
    fn small_timing_errors_make_no_gaps() {
        let mut m = Mixer::new(true, false);
        m.add(Source::System, 0, &tone(1000, 0.3));
        m.add(Source::System, 1030, &tone(1000, 0.3));
        m.add(Source::System, 1980, &tone(1000, 0.3));
        let (_, out) = m.take(3000);
        assert!(out.iter().all(|f| f[0] == 0.3));
        // A real gap stays a gap.
        m.add(Source::System, 9000, &tone(10, 0.3));
        assert_eq!(m.take(9010).1.iter().filter(|f| f[0] > 0.0).count(), 10);
    }

    #[test]
    fn loud_sums_never_clip() {
        let mut m = Mixer::new(true, true);
        m.add(Source::System, 0, &tone(10, 0.9));
        m.add(Source::Microphone, 0, &tone(10, 0.9));
        let (_, out) = m.take(12);
        assert!(out[0][0] > 0.9 && out[0][0] <= 1.0);
        assert_eq!(out[11], [0.0; 2]);
    }

    #[test]
    fn frames_are_even_and_stay_on_the_display() {
        let f = framing(None, 1512.0, 982.0, 2.0);
        assert_eq!((f.source, f.size), (Rect::new(0.0, 0.0, 1512.0, 982.0), (3024, 1964)));
        // The origin moves from the bottom left to the top left.
        let f = framing(Some(Rect::new(100.0, 200.0, 301.0, 150.0)), 1000.0, 800.0, 1.0);
        assert_eq!((f.source, f.size), (Rect::new(100.0, 450.0, 300.0, 150.0), (300, 150)));
        // Tiny areas grow, and move inward at the edge.
        let f = framing(Some(Rect::new(995.0, 0.0, 5.0, 5.0)), 1000.0, 800.0, 1.0);
        assert_eq!((f.source, f.size), (Rect::new(872.0, 672.0, 128.0, 128.0), (128, 128)));
    }

    #[test]
    fn labels_and_formats() {
        assert_eq!(time_label(7.9), "0:07");
        assert_eq!(time_label(3723.0), "1:02:03");
        assert!(fits_h264((3024, 1964)) && fits_h264((2304, 4096)) && !fits_h264((5120, 2880)));
    }
}
