//! Optional per-frame timing of the sketch editor, turned on by `MCADR_SKETCH_TIMING=1`.
//!
//! Off by default: with the flag unset (or empty / `0`) every entry point returns before
//! reading the clock, allocating or touching the recorder, so the hot path pays only a flag
//! check. When on, the phases of a sketch frame are collected and summarised about twice a
//! second; frames over 16 ms are logged individually with their phases.

use std::cell::RefCell;
use std::time::Instant;

/// Whether `value` of `MCADR_SKETCH_TIMING` turns the profiler on: set and neither empty nor `0`.
pub(crate) fn enabled_from(value: Option<&str>) -> bool {
    matches!(value, Some(v) if !v.is_empty() && v != "0")
}

/// Whether the profiler is on, read from the environment once.
pub fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| enabled_from(std::env::var("MCADR_SKETCH_TIMING").ok().as_deref()))
}

/// A phase of a sketch frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// `sketch_section`: the side bar's sketch controls.
    Sidebar,
    /// `sketch_input`: hit-testing and drag input.
    Input,
    /// `paint_frame`: the 3D picture, redrawn or reused.
    Frame3d,
    /// `paint_grid`: the grid mesh, a part of `paint`.
    Grid,
    /// `sk.paint` and `draft.paint`.
    Paint,
}

impl Phase {
    const ALL: [Phase; 5] = [Phase::Sidebar, Phase::Input, Phase::Frame3d, Phase::Grid, Phase::Paint];

    fn index(self) -> usize {
        match self {
            Phase::Sidebar => 0,
            Phase::Input => 1,
            Phase::Frame3d => 2,
            Phase::Grid => 3,
            Phase::Paint => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Phase::Sidebar => "sidebar",
            Phase::Input => "input",
            Phase::Frame3d => "frame_3d",
            Phase::Grid => "grid",
            Phase::Paint => "paint",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Sample {
    present: bool,
    ms: [f64; 5],
    redrawn: bool,
    smooth: bool,
}

struct Recorder {
    frame: Sample,
    window_start: Option<Instant>,
    frames: u32,
    redrawn_frames: u32,
    sums: [f64; 5],
    maxes: [f64; 5],
    total_sum: f64,
    total_max: f64,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            frame: Sample::default(),
            window_start: None,
            frames: 0,
            redrawn_frames: 0,
            sums: [0.0; 5],
            maxes: [0.0; 5],
            total_sum: 0.0,
            total_max: 0.0,
        }
    }
}

thread_local! {
    static RECORDER: RefCell<Recorder> = RefCell::new(Recorder::default());
}

/// Runs `f` in `phase`, timing it only when the profiler is on.
pub fn time<T>(phase: Phase, f: impl FnOnce() -> T) -> T {
    time_when(enabled(), phase, f)
}

fn time_when<T>(on: bool, phase: Phase, f: impl FnOnce() -> T) -> T {
    if !on {
        return f();
    }
    let start = Instant::now();
    let out = f();
    record(phase, start.elapsed().as_secs_f64() * 1000.0);
    out
}

fn record(phase: Phase, ms: f64) {
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        r.frame.present = true;
        r.frame.ms[phase.index()] += ms;
    });
}

/// Records a `paint_frame` call and whether it redrew the picture and drew it smooth.
pub fn record_frame3d(ms: f64, redrawn: bool, smooth: bool) {
    if !enabled() {
        return;
    }
    RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        r.frame.present = true;
        r.frame.ms[Phase::Frame3d.index()] += ms;
        r.frame.redrawn |= redrawn;
        r.frame.smooth = smooth;
    });
}

/// Starts a frame's sample.
pub fn begin_frame() {
    if !enabled() {
        return;
    }
    RECORDER.with(|r| r.borrow_mut().frame = Sample::default());
}

/// Ends a frame's sample: logs a slow frame and flushes the summary every ~500 ms.
pub fn end_frame() {
    if !enabled() {
        return;
    }
    let lines = RECORDER.with(|r| {
        let mut r = r.borrow_mut();
        if !r.frame.present {
            return Vec::new();
        }
        let f = r.frame;
        r.frame = Sample::default();
        let total = f.ms[Phase::Sidebar.index()] + f.ms[Phase::Input.index()] + f.ms[Phase::Frame3d.index()] + f.ms[Phase::Paint.index()];
        r.frames = r.frames.saturating_add(1);
        for (i, p) in Phase::ALL.iter().enumerate() {
            r.sums[i] += f.ms[p.index()];
            r.maxes[i] = r.maxes[i].max(f.ms[p.index()]);
        }
        r.total_sum += total;
        r.total_max = r.total_max.max(total);
        if f.redrawn {
            r.redrawn_frames = r.redrawn_frames.saturating_add(1);
        }
        let mut lines = Vec::new();
        if total > 16.0 {
            lines.push(format!(
                "sketch slow frame {total:.2} ms: sidebar={:.2} input={:.2} frame_3d={:.2} ({}, {}) grid={:.2} paint={:.2}",
                f.ms[Phase::Sidebar.index()],
                f.ms[Phase::Input.index()],
                f.ms[Phase::Frame3d.index()],
                if f.redrawn { "redrawn" } else { "cached" },
                if f.smooth { "smooth" } else { "fast" },
                f.ms[Phase::Grid.index()],
                f.ms[Phase::Paint.index()],
            ));
        }
        let now = Instant::now();
        let start = *r.window_start.get_or_insert(now);
        if now.duration_since(start).as_millis() >= 500 && r.frames > 0 {
            let n = f64::from(r.frames);
            let mut line = format!(
                "sketch frame timing: {} frames (redrawn {}), total avg {:.2} max {:.2} ms",
                r.frames,
                r.redrawn_frames,
                r.total_sum / n,
                r.total_max
            );
            for p in Phase::ALL {
                let i = p.index();
                line.push_str(&format!(" | {} avg {:.2} max {:.2}", p.name(), r.sums[i] / n, r.maxes[i]));
            }
            lines.push(line);
            r.frames = 0;
            r.redrawn_frames = 0;
            r.sums = [0.0; 5];
            r.maxes = [0.0; 5];
            r.total_sum = 0.0;
            r.total_max = 0.0;
            r.window_start = Some(now);
        }
        lines
    });
    for line in lines {
        crate::log::write(&line);
        eprintln!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_is_on_when_set_and_not_zero_or_empty() {
        assert!(enabled_from(Some("1")));
        assert!(enabled_from(Some("true")));
        assert!(enabled_from(Some("2")));
        assert!(!enabled_from(Some("0")));
        assert!(!enabled_from(Some("")));
        assert!(!enabled_from(None));
    }

    #[test]
    fn disabled_timing_records_nothing() {
        RECORDER.with(|r| *r.borrow_mut() = Recorder::default());
        let out = time_when(false, Phase::Sidebar, || 7);
        assert_eq!(out, 7);
        RECORDER.with(|r| assert!(!r.borrow().frame.present));
    }
}
