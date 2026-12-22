//! `UI_PROBE_BENCH=1`: measures one start, scrolling, typing and resizing, prints the result and quits.

use std::time::{Duration, Instant};

use gpui_kit::*;

use crate::{Shell, data};

const FRAMES: usize = 240;
const PHASES: [&str; 4] = ["idle", "scroll", "type", "resize"];

struct Bench {
    shell: Entity<Shell>,
    phase: usize,
    frames: Vec<Duration>,
    last: Instant,
    cpu: Duration,
    cells: usize,
}

pub fn start(started: Instant, shell: &Entity<Shell>, window: &mut Window, _: &mut App) {
    if std::env::var_os("UI_PROBE_BENCH").is_none() {
        return;
    }
    let bench = Bench {
        shell: shell.clone(),
        phase: 0,
        frames: Vec::new(),
        last: Instant::now(),
        cpu: Duration::ZERO,
        cells: 0,
    };
    // The first callback runs before the first frame is on screen, the second one after it
    window.on_next_frame(move |window, _| {
        window.refresh();
        window.on_next_frame(move |window, cx| {
            println!("start_ms {:.0}", started.elapsed().as_secs_f64() * 1e3);
            bench.next(window, cx);
        });
    });
}

impl Bench {
    fn next(mut self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        self.frames.push(now - self.last);
        self.last = now;
        if self.frames.len() > FRAMES {
            self.report(cx);
            self.phase += 1;
        }
        if self.frames.len() <= 1 {
            self.cpu = cpu_time();
            self.cells = self.rendered_cells(cx);
        }
        if self.phase == PHASES.len() {
            println!("rss_kb {}", status_field("VmRSS:"));
            println!("peak_rss_kb {}", status_field("VmHWM:"));
            cx.quit();
            return;
        }
        self.step(window, cx);
        window.refresh();
        window.on_next_frame(move |window, cx| self.next(window, cx));
    }

    fn step(&self, window: &mut Window, cx: &mut App) {
        let frame = self.frames.len();
        let script = self.shell.read(cx).scripts[0].clone();
        match PHASES[self.phase] {
            "scroll" => script.update(cx, |script, cx| {
                script.table.update(cx, |table, cx| {
                    table.scroll_to_row(frame * (data::ROWS - 1) / FRAMES, cx)
                })
            }),
            "type" => script.update(cx, |script, cx| {
                script
                    .editor
                    .update(cx, |editor, cx| editor.insert("ы", window, cx))
            }),
            "resize" => {
                let delta = (frame % 60) as f32 * 4.;
                window.resize(size(px(1280. - delta), px(800. - delta)));
            }
            _ => {}
        }
    }

    fn rendered_cells(&self, cx: &App) -> usize {
        let script = self.shell.read(cx).scripts[0].read(cx);
        script.table.read(cx).delegate().rendered_cells
    }

    fn report(&mut self, cx: &App) {
        let cpu = cpu_time() - self.cpu;
        let cells = self.rendered_cells(cx) - self.cells;
        // The first interval belongs to the previous phase
        let mut frames = self.frames.split_off(1);
        self.frames.clear();
        frames.sort();
        let ms = |time: Duration| time.as_secs_f64() * 1e3;
        println!(
            "{} p50_ms {:.1} p95_ms {:.1} max_ms {:.1} cpu_ms_per_frame {:.1} cells_per_frame {}",
            PHASES[self.phase],
            ms(frames[FRAMES / 2]),
            ms(frames[FRAMES * 95 / 100]),
            ms(frames[FRAMES - 1]),
            ms(cpu) / FRAMES as f64,
            cells / FRAMES,
        );
    }
}

fn status_field(name: &str) -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            let line = text.lines().find(|line| line.starts_with(name))?;
            Some(line.split_whitespace().nth(1)?.to_string())
        })
        .unwrap_or_else(|| "unknown".into())
}

/// CPU time of all threads, Linux only.
fn cpu_time() -> Duration {
    // Fields 14 and 15 count ticks of 10 ms, the name in field 2 has no spaces
    let ticks: u64 = std::fs::read_to_string("/proc/self/stat")
        .unwrap_or_default()
        .split_whitespace()
        .skip(13)
        .take(2)
        .filter_map(|ticks| ticks.parse::<u64>().ok())
        .sum();
    Duration::from_millis(ticks * 10)
}
