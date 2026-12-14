//! State and types for the ADB Tools tab (scrcpy mirror, APK install, file push, A/B slot switch).

use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Standard Android hardware/navigation keys sent via `adb shell input keyevent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AndroidKey {
    Back,
    Home,
    Recents,
    Power,
    VolumeDown,
    VolumeUp,
}

impl AndroidKey {
    pub(crate) const fn keycode(self) -> u16 {
        match self {
            Self::Back => 4,
            Self::Home => 3,
            Self::Recents => 187,
            Self::Power => 26,
            Self::VolumeDown => 25,
            Self::VolumeUp => 24,
        }
    }
}

#[derive(Debug)]
pub(crate) struct AdbToolsState {
    pub(crate) scrcpy_custom_path: Option<String>,
    pub(crate) scrcpy_detected_path: Option<String>,
    pub(crate) scrcpy_downloading: bool,
    pub(crate) scrcpy_running: bool,
    pub(crate) scrcpy_turn_screen_off: bool,
    pub(crate) scrcpy_stay_awake: bool,
    pub(crate) scrcpy_no_audio: bool,
    pub(crate) scrcpy_child: Arc<Mutex<Option<Child>>>,
    pub(crate) scrcpy_stop_requested: Arc<AtomicBool>,
    pub(crate) apk_files: Vec<String>,
    pub(crate) push_files: Vec<String>,
    pub(crate) reboot_after_slot_switch: bool,
    pub(crate) status_notice: Option<String>,
    pub(crate) controls_window_id: Option<iced::window::Id>,
}

impl Default for AdbToolsState {
    fn default() -> Self {
        Self {
            scrcpy_custom_path: None,
            scrcpy_detected_path: None,
            scrcpy_downloading: false,
            scrcpy_running: false,
            scrcpy_turn_screen_off: false,
            scrcpy_stay_awake: true,
            scrcpy_no_audio: false,
            scrcpy_child: Arc::new(Mutex::new(None)),
            scrcpy_stop_requested: Arc::new(AtomicBool::new(false)),
            apk_files: Vec::new(),
            push_files: Vec::new(),
            reboot_after_slot_switch: true,
            status_notice: None,
            controls_window_id: None,
        }
    }
}

impl AdbToolsState {
    pub(crate) fn active_scrcpy_path(&self) -> Option<&str> {
        self.scrcpy_custom_path
            .as_deref()
            .or(self.scrcpy_detected_path.as_deref())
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
