//! `CREMA_SCRIPT`: a short sequence of steps the app plays on its own and then screenshots,
//! so the UI can be checked without a person at the keyboard.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::app::{App, Message};
use crate::keymap::{KeySpec, Mods};

/// How long a `wait-*` step may wait before the run fails.
const TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    WaitScan,
    WaitThumbs,
    WaitWrites,
    Wait(Duration),
    Key(KeySpec, Mods),
    /// Clicks the shown asset at this index.
    Click(usize),
    Scroll(f32),
    /// Scrolls from the top to the end at this many pixels a frame, logging frame times.
    Sweep(f32),
    Focus,
    Shot(PathBuf),
    /// Writes `name rating flag` per shown asset.
    Dump(PathBuf),
}

/// `wait-scan wait-thumbs key:3 key:shift+Right scroll:2000 sweep:40 shot:/tmp/a.png`,
/// separated by spaces, commas, or semicolons.
pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    text.split([' ', ',', ';', '\n'])
        .filter(|word| !word.is_empty())
        .map(parse_step)
        .collect()
}

fn parse_step(word: &str) -> Result<Step, String> {
    let (name, arg) = word.split_once(':').unwrap_or((word, ""));
    let number = |arg: &str| {
        arg.parse::<f32>()
            .map_err(|_| format!("{word}: {arg} is not a number"))
    };
    Ok(match name {
        "wait-scan" => Step::WaitScan,
        "wait-thumbs" => Step::WaitThumbs,
        "wait-writes" => Step::WaitWrites,
        "wait" => Step::Wait(Duration::from_millis(number(arg)? as u64)),
        "key" => {
            let mut mods = Mods::NONE;
            let mut parts: Vec<&str> = arg.split('+').collect();
            let key = parts.pop().filter(|k| !k.is_empty()).unwrap_or("+");
            for part in parts {
                match part {
                    "shift" => mods.shift = true,
                    "cmd" | "ctrl" => mods.command = true,
                    other => return Err(format!("{word}: unknown modifier {other}")),
                }
            }
            let key = KeySpec::parse(key).ok_or_else(|| format!("{word}: unknown key"))?;
            Step::Key(key, mods)
        }
        "click" => Step::Click(number(arg)? as usize),
        "scroll" => Step::Scroll(number(arg)?),
        "sweep" => Step::Sweep(number(arg)?.max(1.0)),
        "focus" => Step::Focus,
        "shot" if !arg.is_empty() => Step::Shot(arg.into()),
        "dump" if !arg.is_empty() => Step::Dump(arg.into()),
        _ => return Err(format!("unknown step {word}")),
    })
}

/// What the shell does for the script on this frame.
#[derive(Debug)]
pub enum Op {
    Dispatch(Message),
    Screenshot(PathBuf),
    Dump(PathBuf, String),
    Log(String),
    Fail(String),
    Exit,
}

pub struct Script {
    steps: VecDeque<Step>,
    finale: PathBuf,
    step_started: Option<Instant>,
    awaiting_shot: bool,
    done: bool,
    sweep: Option<SweepLog>,
}

struct SweepLog {
    y: f32,
    last_frame: Option<Instant>,
    intervals: Vec<Duration>,
    views: Vec<Duration>,
}

impl Script {
    pub fn new(steps: Vec<Step>, finale: PathBuf) -> Script {
        Script {
            steps: steps.into(),
            finale,
            step_started: None,
            awaiting_shot: false,
            done: false,
            sweep: None,
        }
    }

    pub fn shot_saved(&mut self) {
        self.awaiting_shot = false;
    }

    /// Called once per frame with how long the last `view` took.
    pub fn tick(&mut self, app: &App, now: Instant, view_time: Duration) -> Vec<Op> {
        if self.awaiting_shot {
            return Vec::new();
        }
        if self.done {
            return vec![Op::Exit];
        }
        let Some(step) = self.steps.front().cloned() else {
            self.awaiting_shot = true;
            self.done = true;
            return vec![Op::Screenshot(self.finale.clone())];
        };
        let started = *self.step_started.get_or_insert(now);
        let waited = now - started;
        let ready = match &step {
            Step::WaitScan => app.scan_done(),
            Step::WaitThumbs => app.scan_done() && app.visible_thumbs_settled(),
            Step::WaitWrites => app.writes_pending() == 0,
            Step::Wait(duration) => waited >= *duration,
            _ => true,
        };
        if !ready {
            return if waited > TIMEOUT {
                vec![Op::Fail(format!("timed out on {step:?}"))]
            } else {
                Vec::new()
            };
        }
        let ops = match step {
            Step::Key(key, mods) => vec![Op::Dispatch(Message::Key(key, mods))],
            Step::Click(index) => match app.library.shown().get(index) {
                Some(&id) => vec![Op::Dispatch(Message::CellPressed(id))],
                None => vec![Op::Fail(format!("no asset at {index}"))],
            },
            Step::Scroll(y) => vec![Op::Dispatch(Message::ScrollTo(y))],
            Step::Focus => vec![Op::Dispatch(Message::WindowFocused)],
            Step::Shot(path) => {
                self.awaiting_shot = true;
                vec![Op::Screenshot(path)]
            }
            Step::Dump(path) => vec![Op::Dump(path, dump(app))],
            Step::Sweep(speed) => return self.sweep(app, now, view_time, speed),
            Step::WaitScan | Step::WaitThumbs | Step::WaitWrites | Step::Wait(_) => Vec::new(),
        };
        self.advance();
        ops
    }

    fn advance(&mut self) {
        self.steps.pop_front();
        self.step_started = None;
    }

    fn sweep(&mut self, app: &App, now: Instant, view_time: Duration, speed: f32) -> Vec<Op> {
        let log = self.sweep.get_or_insert(SweepLog {
            y: 0.0,
            last_frame: None,
            intervals: Vec::new(),
            views: Vec::new(),
        });
        if let Some(last) = log.last_frame {
            log.intervals.push(now - last);
            log.views.push(view_time);
        }
        log.last_frame = Some(now);
        let count = app.library.shown().len();
        let end = (app.layout().content_height(count) - app.grid_size.height).max(0.0);
        if log.y >= end && log.last_frame.is_some() && !log.intervals.is_empty() {
            let report = report(log, count, app.layout().columns);
            self.sweep = None;
            self.advance();
            return vec![Op::Log(report), Op::Dispatch(Message::ScrollTo(0.0))];
        }
        log.y = (log.y + speed).min(end);
        vec![Op::Dispatch(Message::ScrollTo(log.y))]
    }
}

fn report(log: &SweepLog, count: usize, columns: usize) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let stats = |values: &[Duration]| {
        let mut sorted: Vec<f64> = values.iter().copied().map(ms).collect();
        sorted.sort_by(f64::total_cmp);
        let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        (mean, at(0.5), at(0.95), at(0.99), sorted[sorted.len() - 1])
    };
    let (mean, p50, p95, p99, max) = stats(&log.intervals);
    let (vmean, v50, v95, v99, vmax) = stats(&log.views);
    let slow = log
        .intervals
        .iter()
        .filter(|d| ms(**d) > 1000.0 / 60.0 + 1.0)
        .count();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "sweep: {count} assets, {columns} columns, {} frames to y={:.0}",
        log.intervals.len(),
        log.y
    );
    let _ = writeln!(
        out,
        "  frame interval ms: mean {mean:.2} p50 {p50:.2} p95 {p95:.2} p99 {p99:.2} max {max:.2}; {slow} frames over 17.7 ms ({:.1} fps mean)",
        1000.0 / mean
    );
    let _ = write!(
        out,
        "  view() ms:         mean {vmean:.3} p50 {v50:.3} p95 {v95:.3} p99 {v99:.3} max {vmax:.3}"
    );
    out
}

fn dump(app: &App) -> String {
    let mut out = String::new();
    for &id in app.library.shown() {
        let (Some(asset), Some(meta)) = (app.library.asset(id), app.library.meta(id)) else {
            continue;
        };
        let _ = writeln!(
            out,
            "{} {} {:?}",
            asset.primary().name().to_string_lossy(),
            meta.rating.stars(),
            meta.flag
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::key::Named;

    #[test]
    fn parses_every_step() {
        let steps = parse(
            "wait-scan, wait-thumbs; wait-writes wait:250 key:3 key:shift+Right key:cmd+a \
             click:4 scroll:2000 sweep:40 focus shot:/tmp/a.png dump:/tmp/d.txt",
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::WaitScan,
                Step::WaitThumbs,
                Step::WaitWrites,
                Step::Wait(Duration::from_millis(250)),
                Step::Key(KeySpec::Char('3'), Mods::NONE),
                Step::Key(KeySpec::Named(Named::ArrowRight), Mods::SHIFT),
                Step::Key(KeySpec::Char('a'), Mods::COMMAND),
                Step::Click(4),
                Step::Scroll(2000.0),
                Step::Sweep(40.0),
                Step::Focus,
                Step::Shot("/tmp/a.png".into()),
                Step::Dump("/tmp/d.txt".into()),
            ]
        );
    }

    #[test]
    fn key_plus_and_minus_parse() {
        assert_eq!(
            parse("key:cmd+= key:cmd+-").unwrap(),
            [
                Step::Key(KeySpec::Char('='), Mods::COMMAND),
                Step::Key(KeySpec::Char('-'), Mods::COMMAND)
            ]
        );
    }

    #[test]
    fn rejects_unknown_steps() {
        for bad in [
            "jump",
            "key:Nope",
            "key:alt+3",
            "scroll:far",
            "shot:",
            "wait:soon",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
