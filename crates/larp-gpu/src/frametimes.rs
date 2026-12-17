//! Every time between presents, for benchmarks (from ReVictory-RDNA3):
//! - `LARP_FRAMETIMES=<file>` appends one line per present (microseconds since
//!   the previous present), flushed every second.
//! - `LARP_PERF_LOG=<file>` writes a lightweight, zero-stutter CSV telemetry log
//!   (`elapsed_ms,frame_ms,fps,present_wait_ms,vram_used_mb,is_spike`) through a
//!   64 KiB `BufWriter` flushed periodically (every 2 s, never per frame) and
//!   emits a single-block summary to `play.log` and `perf-summary.txt` on exit.
//!   Unset: a single relaxed atomic load per present.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::time::Instant;

/// 0 not read yet, 1 off, 2 on.
static STATE: AtomicU8 = AtomicU8::new(0);
static OUT: Mutex<Option<(std::io::BufWriter<std::fs::File>, Instant)>> = Mutex::new(None);

/// Notes one time between presents, in microseconds.
pub(crate) fn note(us: u64) {
    let state = match STATE.load(Relaxed) {
        0 => {
            let file = std::env::var_os("LARP_FRAMETIMES")
                .filter(|v| !v.is_empty())
                .and_then(|path| std::fs::OpenOptions::new().create(true).append(true).open(path).ok());
            let on = file.is_some();
            if let Some(file) = file {
                *OUT.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::io::BufWriter::new(file), Instant::now()));
            }
            STATE.store(if on { 2 } else { 1 }, Relaxed);
            if on { 2 } else { 1 }
        }
        s => s,
    };
    if state != 2 {
        return;
    }
    let mut out = OUT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((w, flushed)) = out.as_mut() {
        let _ = writeln!(w, "{us}");
        if flushed.elapsed().as_secs() >= 1 {
            let _ = w.flush();
            *flushed = Instant::now();
        }
    }
}

// ---------------------------------------------------------------------------
// `LARP_PERF_LOG`: lightweight CSV + exit summary
// ---------------------------------------------------------------------------

const SPIKE_33_US: u32 = 33_300;
const SPIKE_50_US: u32 = 50_000;
const SPIKE_100_US: u32 = 100_000;
const PERF_BUF_CAP: usize = 64 * 1024;
const PERF_FLUSH_SECS: u64 = 2;
const WORST_SPIKES_KEPT: usize = 5;

/// 0 not read yet, 1 off, 2 on.
static PERF_STATE: AtomicU8 = AtomicU8::new(0);
static PERF_FINISHED: AtomicBool = AtomicBool::new(false);
static PERF: Mutex<Option<PerfRecorder>> = Mutex::new(None);

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> std::ffi::c_int;
}

extern "C" fn atexit_finish_perf_log() {
    finish_perf_log();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpikeSample {
    elapsed_ms: u64,
    frame_us: u32,
    present_us: u64,
    vram_mb: u64,
}

struct PerfStats {
    frame_us: Vec<u32>,
    spikes_33: u64,
    spikes_50: u64,
    spikes_100: u64,
    worst: Vec<SpikeSample>,
}

impl PerfStats {
    fn new() -> Self {
        Self {
            frame_us: Vec::with_capacity(60_000),
            spikes_33: 0,
            spikes_50: 0,
            spikes_100: 0,
            worst: Vec::with_capacity(WORST_SPIKES_KEPT + 1),
        }
    }

    fn record(&mut self, elapsed_ms: u64, frame_us: u32, present_us: u64, vram_mb: u64) -> bool {
        self.frame_us.push(frame_us);
        let is_spike = frame_us >= SPIKE_33_US;
        if is_spike {
            self.spikes_33 += 1;
            if frame_us >= SPIKE_50_US {
                self.spikes_50 += 1;
            }
            if frame_us >= SPIKE_100_US {
                self.spikes_100 += 1;
            }
            if self.worst.len() < WORST_SPIKES_KEPT
                || self.worst.last().is_some_and(|w| frame_us > w.frame_us)
            {
                self.worst.push(SpikeSample { elapsed_ms, frame_us, present_us, vram_mb });
                self.worst.sort_by(|a, b| b.frame_us.cmp(&a.frame_us));
                self.worst.truncate(WORST_SPIKES_KEPT);
            }
        }
        is_spike
    }

    fn format_summary(&mut self) -> Option<String> {
        let n = self.frame_us.len();
        if n == 0 {
            return None;
        }
        let sum_us: u64 = self.frame_us.iter().map(|&u| u64::from(u)).sum();
        let avg_ms = (sum_us as f64 / n as f64) / 1000.0;
        let avg_fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

        self.frame_us.sort_unstable();
        let pct_fps = |p: f64| -> (f64, f64) {
            let idx = ((n as f64 * p).ceil() as usize).saturating_sub(1).min(n - 1);
            let ms = f64::from(self.frame_us[idx]) / 1000.0;
            let fps = if ms > 0.0 { 1000.0 / ms } else { 0.0 };
            (fps, ms)
        };
        let (low1_fps, low1_ms) = pct_fps(0.99);
        let (low01_fps, low01_ms) = pct_fps(0.999);

        let mut out = String::with_capacity(512);
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "=== PERF SUMMARY ({n} frames) ===\n\
                 avg_fps      : {avg_fps:.2} ({avg_ms:.2} ms)\n\
                 1%_low_fps   : {low1_fps:.2} ({low1_ms:.2} ms)\n\
                 0.1%_low_fps : {low01_fps:.2} ({low01_ms:.2} ms)\n\
                 total_spikes : >33.3ms={} / >50ms={} / >100ms={}\n\
                 worst_5_spikes:",
                self.spikes_33, self.spikes_50, self.spikes_100
            ),
        );
        if self.worst.is_empty() {
            out.push_str(" none\n");
        } else {
            out.push('\n');
            for (i, s) in self.worst.iter().enumerate() {
                let _ = std::fmt::Write::write_fmt(
                    &mut out,
                    format_args!(
                        "  #{}: t={:.1}s ({}ms) | frame={:.2}ms | present_wait={:.2}ms | vram={}MB\n",
                        i + 1,
                        s.elapsed_ms as f64 / 1000.0,
                        s.elapsed_ms,
                        f64::from(s.frame_us) / 1000.0,
                        s.present_us as f64 / 1000.0,
                        s.vram_mb,
                    ),
                );
            }
        }
        Some(out)
    }
}

struct PerfRecorder {
    writer: std::io::BufWriter<std::fs::File>,
    summary_path: PathBuf,
    started: Instant,
    last_flush: Instant,
    stats: PerfStats,
}

/// Records one presented frame into `LARP_PERF_LOG` (if enabled).
pub(crate) fn note_perf(dt_us: u32, present_wait_us: u64, vram_used_mb: u64) {
    let state = match PERF_STATE.load(Relaxed) {
        0 => {
            let initialized = std::env::var_os("LARP_PERF_LOG")
                .filter(|v| !v.is_empty())
                .and_then(|raw| {
                    let path = PathBuf::from(raw);
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let file = std::fs::File::create(&path).ok()?;
                    let mut writer = std::io::BufWriter::with_capacity(PERF_BUF_CAP, file);
                    let _ = writeln!(writer, "elapsed_ms,frame_ms,fps,present_wait_ms,vram_used_mb,is_spike");
                    let summary_path = path.with_file_name("perf-summary.txt");
                    let now = Instant::now();
                    Some(PerfRecorder {
                        writer,
                        summary_path,
                        started: now,
                        last_flush: now,
                        stats: PerfStats::new(),
                    })
                });
            let on = initialized.is_some();
            if let Some(rec) = initialized {
                *PERF.lock().unwrap_or_else(|e| e.into_inner()) = Some(rec);
                // SAFETY: `atexit_finish_perf_log` is an `extern "C" fn()` safe to call at exit.
                unsafe {
                    let _ = atexit(atexit_finish_perf_log);
                }
            }
            PERF_STATE.store(if on { 2 } else { 1 }, Relaxed);
            if on { 2 } else { 1 }
        }
        s => s,
    };
    if state != 2 {
        return;
    }

    let mut guard = PERF.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = guard.as_mut() else { return };
    let elapsed_ms = rec.started.elapsed().as_millis() as u64;
    let is_spike = rec.stats.record(elapsed_ms, dt_us, present_wait_us, vram_used_mb);
    let frame_ms = f64::from(dt_us) / 1000.0;
    let fps = if dt_us > 0 { 1_000_000.0 / f64::from(dt_us) } else { 0.0 };
    let present_ms = present_wait_us as f64 / 1000.0;
    let _ = writeln!(
        rec.writer,
        "{elapsed_ms},{frame_ms:.2},{fps:.2},{present_ms:.2},{vram_used_mb},{}",
        u8::from(is_spike)
    );
    if rec.last_flush.elapsed().as_secs() >= PERF_FLUSH_SECS {
        let _ = rec.writer.flush();
        rec.last_flush = Instant::now();
    }
}

/// Flushes `LARP_PERF_LOG` and emits the single-block summary to `play.log`
/// and `perf-summary.txt`. Safe to call multiple times (idempotent).
pub fn finish_perf_log() {
    if PERF_STATE.load(Relaxed) != 2 || PERF_FINISHED.swap(true, Relaxed) {
        return;
    }
    let mut guard = PERF.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = guard.as_mut() else { return };
    let _ = rec.writer.flush();
    if let Some(summary) = rec.stats.format_summary() {
        let _ = std::fs::write(&rec.summary_path, &summary);
        tracing::info!("\n{summary}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_stats_counts_spikes_percentiles_and_top_five() {
        let mut s = PerfStats::new();
        for i in 0..990 {
            assert!(!s.record(i * 16, 16_667, 500, 5800));
        }
        // 10 spikes: 4x 35ms, 3x 60ms, 3x 120ms+
        for i in 0..4 {
            assert!(s.record(20_000 + i * 100, 35_000, 1_200, 6100));
        }
        for i in 0..3 {
            assert!(s.record(30_000 + i * 100, 60_000, 2_500, 6300));
        }
        assert!(s.record(40_000, 110_000, 5_000, 6400));
        assert!(s.record(41_000, 140_000, 8_000, 6500));
        assert!(s.record(42_000, 125_000, 6_000, 6450));

        assert_eq!((s.spikes_33, s.spikes_50, s.spikes_100), (10, 6, 3));
        assert_eq!(s.worst.len(), 5);
        assert_eq!(s.worst[0].frame_us, 140_000);
        assert_eq!(s.worst[1].frame_us, 125_000);
        assert_eq!(s.worst[2].frame_us, 110_000);
        assert_eq!(s.worst[3].frame_us, 60_000);
        assert_eq!(s.worst[4].frame_us, 60_000);

        let text = s.format_summary().expect("summary");
        assert!(text.contains("PERF SUMMARY (1000 frames)"));
        assert!(text.contains(">33.3ms=10 / >50ms=6 / >100ms=3"));
        assert!(text.contains("frame=140.00ms"));
        assert!(text.contains("vram=6500MB"));
    }
}
