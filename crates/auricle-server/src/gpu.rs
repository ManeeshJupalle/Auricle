//! What tells an engine that the one before it died on the graphics card.
//!
//! whisper.cpp's Vulkan code ends the process with `exit(1)` when the card
//! stops answering, say on a driver reset: no panic for the diagnostics hook
//! to see, and an overlay that restarts the engine onto the same card. So
//! while a meeting or dictation transcribes on a card, a marker file names it.
//! Only a process that died mid-transcription leaves it behind, and the next
//! engine takes that as its cue to move transcription to the processor.

use std::path::{Path, PathBuf};

use auricle_core::Result;

use crate::store::Store;

const FILE: &str = "gpu-in-use";

/// Held while transcription runs on a graphics card; the marker goes with it.
pub(crate) struct GpuMark(PathBuf);

impl GpuMark {
    /// Mark transcription on `gpu` as under way. None if the marker can't be
    /// written, which costs only the fallback, not the meeting.
    pub(crate) fn set(data_root: &Path, gpu: &str) -> Option<GpuMark> {
        let path = data_root.join(FILE);
        std::fs::write(&path, gpu).ok()?;
        Some(GpuMark(path))
    }
}

impl Drop for GpuMark {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// If the engine before this one died transcribing on a graphics card, turn
/// the card off for transcription and say why: in the settings, which the
/// dashboard shows, and in the diagnostics. The marker goes last, so a
/// failure here tries again next start.
pub(crate) fn recover(data_root: &Path, store: &Store) -> Result<()> {
    let path = data_root.join(FILE);
    let Ok(gpu) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    store.set_setting("use_gpu", &serde_json::json!(false))?;
    store.set_setting(
        "gpu_turned_off",
        &serde_json::json!({ "at": at, "gpu": gpu }),
    )?;
    crate::diagnostics::record(
        data_root,
        &format!(
            "the engine stopped while transcribing on {gpu}, likely a graphics driver fault; \
             transcription moved to the processor"
        ),
    );
    std::fs::remove_file(&path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("auricle-gpu-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_transcription_that_ends_takes_its_marker_with_it() {
        let dir = root("ends");
        let store = Store::open(&dir.join("auricle.db")).unwrap();
        drop(GpuMark::set(&dir, "Radeon RX 7600").unwrap());
        recover(&dir, &store).unwrap();
        assert!(store.all_settings().unwrap().is_empty());
    }

    #[test]
    fn dying_on_the_card_moves_the_next_engine_to_the_processor() {
        let dir = root("dies");
        let store = Store::open(&dir.join("auricle.db")).unwrap();
        // What exit(1) amounts to: the mark is never dropped.
        std::mem::forget(GpuMark::set(&dir, "Radeon RX 7600").unwrap());

        recover(&dir, &store).unwrap();
        let settings = store.all_settings().unwrap();
        assert_eq!(settings["use_gpu"], false);
        assert_eq!(settings["gpu_turned_off"]["gpu"], "Radeon RX 7600");
        assert!(settings["gpu_turned_off"]["at"].as_u64().unwrap() > 0);
        let said = crate::diagnostics::recent_crashes(&dir, 1);
        let message = said[0]["message"].as_str().unwrap();
        assert!(message.contains("Radeon RX 7600"), "{message}");
        assert!(!dir.join(FILE).exists());

        // Once: a setting turned back on stays on.
        store
            .set_setting("use_gpu", &serde_json::json!(true))
            .unwrap();
        recover(&dir, &store).unwrap();
        assert_eq!(store.all_settings().unwrap()["use_gpu"], true);
    }
}
