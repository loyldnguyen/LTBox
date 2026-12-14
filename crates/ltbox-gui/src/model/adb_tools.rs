//! State and types for the ADB Tools tab (scrcpy mirror and A/B slot switch).

use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug)]
pub(crate) struct AdbToolsState {
    pub(crate) scrcpy_detected_path: Option<String>,
    pub(crate) scrcpy_running: bool,
    pub(crate) scrcpy_child: Arc<Mutex<Option<Child>>>,
    pub(crate) scrcpy_stop_requested: Arc<AtomicBool>,
    pub(crate) reboot_after_slot_switch: bool,
    pub(crate) status_notice: Option<String>,
}

impl Default for AdbToolsState {
    fn default() -> Self {
        Self {
            scrcpy_detected_path: None,
            scrcpy_running: false,
            scrcpy_child: Arc::new(Mutex::new(None)),
            scrcpy_stop_requested: Arc::new(AtomicBool::new(false)),
            reboot_after_slot_switch: true,
            status_notice: None,
        }
    }
}

impl AdbToolsState {
    pub(crate) fn active_scrcpy_path(&self) -> Option<&str> {
        self.scrcpy_detected_path.as_deref()
    }

    pub(crate) fn stop_scrcpy_child(&self) {
        self.scrcpy_stop_requested.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.scrcpy_child.lock()
            && let Some(child) = guard.as_mut()
        {
            let _ = child.kill();
        }
    }
}

impl Drop for AdbToolsState {
    fn drop(&mut self) {
        self.stop_scrcpy_child();
        if let Ok(mut guard) = self.scrcpy_child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.wait();
        }
    }
}
