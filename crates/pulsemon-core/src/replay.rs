use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::AppConfig;
use crate::model::{CollectorId, SystemSnapshot};
use crate::provider::{DataProvider, ReplayProgress};

/// Appends SystemSnapshots as NDJSON lines into a `.pmrec` recording file.
pub struct SnapshotRecorder {
    writer: BufWriter<File>,
    frames_written: u64,
}

impl SnapshotRecorder {
    pub fn create(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Self {
            writer: BufWriter::new(file),
            frames_written: 0,
        })
    }

    pub fn append(&mut self, snap: &SystemSnapshot) -> io::Result<()> {
        let line = serde_json::to_string(snap)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        writeln!(self.writer, "{}", line)?;
        self.writer.flush()?;
        self.frames_written += 1;
        Ok(())
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }
}

struct ReplayState {
    cursor: usize,
    paused: bool,
    finished: bool,
    looping: bool,
    last_advance: Instant,
    step_ms: u64,
}

/// Offline DataProvider that replays recorded `.pmrec` sessions cleanly in GUI or TUI.
/// Plays once to the final frame and stops automatically (0% idle CPU/GPU) unless Loop is enabled.
pub struct ReplayProvider {
    frames: Vec<Arc<SystemSnapshot>>,
    state: Mutex<ReplayState>,
}

impl ReplayProvider {
    pub fn from_file(path: &Path, step_ms: u64) -> io::Result<Self> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut frames = Vec::new();
        for line in reader.lines() {
            let text = line?;
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let snap: SystemSnapshot = serde_json::from_str(trimmed)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            frames.push(Arc::new(snap));
        }

        if frames.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "recording file contains no snapshots",
            ));
        }

        let single_frame = frames.len() == 1;
        Ok(Self {
            frames,
            state: Mutex::new(ReplayState {
                cursor: 0,
                paused: false,
                finished: single_frame,
                looping: false,
                last_advance: Instant::now(),
                step_ms: step_ms.max(200),
            }),
        })
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    fn advance_if_due(&self, st: &mut ReplayState) {
        if st.paused || st.finished || self.frames.len() <= 1 {
            return;
        }
        let elapsed_ms = st.last_advance.elapsed().as_millis() as u64;
        if elapsed_ms < st.step_ms {
            return;
        }
        let steps = (elapsed_ms / st.step_ms) as usize;
        st.last_advance = Instant::now();

        let next = st.cursor.saturating_add(steps);
        if next >= self.frames.len() {
            if st.looping {
                st.cursor = next % self.frames.len();
            } else {
                st.cursor = self.frames.len() - 1;
                st.finished = true;
            }
        } else {
            st.cursor = next;
        }
    }
}

impl DataProvider for ReplayProvider {
    fn snapshot(&self) -> Arc<SystemSnapshot> {
        let idx = if let Ok(mut st) = self.state.lock() {
            self.advance_if_due(&mut st);
            st.cursor
        } else {
            0
        };
        Arc::clone(&self.frames[idx.min(self.frames.len() - 1)])
    }

    fn set_subscriptions(&self, _subs: HashSet<CollectorId>) {}

    fn set_paused(&self, paused: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.paused = paused;
            if !paused {
                if st.finished {
                    st.cursor = 0;
                    st.finished = self.frames.len() <= 1;
                }
                st.last_advance = Instant::now();
            }
        }
    }

    fn force_refresh(&self) {
        self.replay_restart();
    }

    fn set_global_refresh(&self, dur: Duration) {
        if let Ok(mut st) = self.state.lock() {
            st.step_ms = (dur.as_millis() as u64).max(200);
        }
    }

    fn apply_config(&self, config: AppConfig) {
        if let Ok(mut st) = self.state.lock() {
            st.step_ms = config.general.refresh_ms.max(200);
        }
    }

    fn replay_progress(&self) -> Option<ReplayProgress> {
        let mut st = self.state.lock().ok()?;
        self.advance_if_due(&mut st);
        Some(ReplayProgress {
            current_frame: st.cursor,
            total_frames: self.frames.len(),
            paused: st.paused,
            finished: st.finished,
            looping: st.looping,
        })
    }

    fn replay_seek(&self, frame_index: usize) {
        if let Ok(mut st) = self.state.lock() {
            let clamped = frame_index.min(self.frames.len() - 1);
            st.cursor = clamped;
            st.finished = !st.looping && clamped + 1 >= self.frames.len();
            st.last_advance = Instant::now();
        }
    }

    fn replay_restart(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.cursor = 0;
            st.paused = false;
            st.finished = self.frames.len() <= 1;
            st.last_advance = Instant::now();
        }
    }

    fn replay_set_loop(&self, looping: bool) {
        if let Ok(mut st) = self.state.lock() {
            st.looping = looping;
            if looping && st.finished {
                st.finished = false;
                st.last_advance = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CollectorStatus;
    use std::collections::BTreeMap;

    #[test]
    fn record_and_replay_pmrec_roundtrip_with_plugin_keys() {
        let tmp = std::env::temp_dir().join(format!("pulsemon_test_{}.pmrec", std::process::id()));
        let mut rec = SnapshotRecorder::create(&tmp).unwrap();

        let mut health = BTreeMap::new();
        health.insert(CollectorId::Cpu, CollectorStatus::Active);
        health.insert(
            CollectorId::Plugin("system_uptime".into()),
            CollectorStatus::Active,
        );

        for seq in 1..=2 {
            let snap = SystemSnapshot {
                sequence_id: seq,
                hostname: "REPLAY-BOX".into(),
                collector_health: Arc::new(health.clone()),
                ..SystemSnapshot::default()
            };
            rec.append(&snap).unwrap();
        }
        assert_eq!(rec.frames_written(), 2);

        let provider = ReplayProvider::from_file(&tmp, 500).unwrap();
        assert_eq!(provider.frame_count(), 2);
        let loaded = provider.snapshot();
        assert_eq!(loaded.hostname, "REPLAY-BOX");
        assert_eq!(
            loaded
                .collector_health
                .get(&CollectorId::Plugin("system_uptime".into())),
            Some(&CollectorStatus::Active)
        );

        // Seek to final frame stops cleanly when looping is disabled
        provider.replay_seek(1);
        let prog = provider.replay_progress().unwrap();
        assert_eq!(prog.current_frame, 1);
        assert!(prog.finished);
        assert!(!prog.looping);

        // Restart resets back to frame 0
        provider.replay_restart();
        let prog2 = provider.replay_progress().unwrap();
        assert_eq!(prog2.current_frame, 0);
        assert!(!prog2.finished);

        let _ = std::fs::remove_file(&tmp);
    }
}
