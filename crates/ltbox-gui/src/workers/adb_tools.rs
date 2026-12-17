//! Off-UI-thread workers for ADB Tools: `scrcpy` auto-discovery/launch and EDL A/B slot switch.

use crate::{ConnectionStatus, ensure_edl, open_edl_session};
use ltbox_core::{i18n::tr, live_tr, tr_args};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(crate) struct ScrcpyLaunchConfig {
    pub(crate) scrcpy_bin: PathBuf,
    pub(crate) adb_bin: Option<PathBuf>,
    pub(crate) serial: Option<String>,
    pub(crate) tcpip: bool,
    pub(crate) child_slot: Arc<Mutex<Option<Child>>>,
    pub(crate) stop_requested: Arc<AtomicBool>,
}

fn hidden_command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

pub(crate) fn scrcpy_cache_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ltbox")
        .join("tools")
        .join("scrcpy")
}

fn find_file_in_dir(dir: &Path, filename: &str, max_depth: usize) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join(filename);
    if direct.is_file() {
        return Some(direct);
    }
    if max_depth == 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Some(found) = find_file_in_dir(&path, filename, max_depth - 1)
        {
            return Some(found);
        }
    }
    None
}

fn find_in_path(filename: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn bundled_scrcpy_candidates(exe_dir: &Path) -> Vec<PathBuf> {
    let name = exe_name("scrcpy");
    let beside_exe = exe_dir.join("scrcpy").join(&name);
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![beside_exe];
        if let Some(contents_dir) = exe_dir.parent() {
            let macos_dir = contents_dir.join("Resources").join("scrcpy");
            candidates.push(macos_dir.join(&name));
        }
        candidates
    }
    #[cfg(not(target_os = "macos"))]
    {
        vec![beside_exe]
    }
}

/// Find the custom `scrcpy` binary bundled alongside LTBox, if present.
fn bundled_scrcpy_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    bundled_scrcpy_candidates(exe_dir)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Find the bundled, cached, or system `scrcpy` executable.
pub(crate) fn resolve_scrcpy_binary() -> Option<PathBuf> {
    if let Some(found) = bundled_scrcpy_binary() {
        return Some(found);
    }
    let name = exe_name("scrcpy");
    let cache_bin = scrcpy_cache_dir().join("bin");
    if let Some(found) = find_file_in_dir(&cache_bin, &name, 3) {
        return Some(found);
    }
    if let Some(found) = find_in_path(&name) {
        return Some(found);
    }
    #[cfg(target_os = "macos")]
    for candidate in ["/opt/homebrew/bin/scrcpy", "/usr/local/bin/scrcpy"] {
        let path = Path::new(candidate);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    None
}

/// Locate an `adb` CLI binary (bundled with `scrcpy`, in cache, in `PATH`, or standard SDK paths).
pub(crate) fn resolve_adb_for_scrcpy(scrcpy_bin: Option<&Path>) -> Option<PathBuf> {
    let adb_name = exe_name("adb");
    if let Some(dir) = scrcpy_bin.and_then(Path::parent) {
        let sibling = dir.join(&adb_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let cache_bin = scrcpy_cache_dir().join("bin");
    if let Some(found) = find_file_in_dir(&cache_bin, &adb_name, 3) {
        return Some(found);
    }
    if let Some(found) = find_in_path(&adb_name) {
        return Some(found);
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in ["/opt/homebrew/bin/adb", "/usr/local/bin/adb"] {
            let path = Path::new(candidate);
            if path.is_file() {
                return Some(path.to_path_buf());
            }
        }
        if let Some(home) = dirs::home_dir() {
            let sdk_adb = home
                .join("Library/Android/sdk/platform-tools")
                .join(&adb_name);
            if sdk_adb.is_file() {
                return Some(sdk_adb);
            }
        }
    }
    None
}

fn merge_env_paths(prepend: &[PathBuf], existing: Option<&OsStr>) -> Option<OsString> {
    let mut combined: Vec<PathBuf> = Vec::new();
    for entry in prepend {
        if !entry.as_os_str().is_empty() && !combined.contains(entry) {
            combined.push(entry.clone());
        }
    }
    if let Some(raw) = existing {
        for entry in std::env::split_paths(raw) {
            if !entry.as_os_str().is_empty() && !combined.contains(&entry) {
                combined.push(entry);
            }
        }
    }
    std::env::join_paths(combined).ok()
}

fn configure_adb_env(cmd: &mut Command, adb_bin: Option<&Path>) {
    let mut path_entries = Vec::new();
    if let Some(adb) = adb_bin {
        cmd.env("ADB", adb);
        if let Some(dir) = adb.parent() {
            path_entries.push(dir.to_path_buf());
        }
    }
    #[cfg(target_os = "macos")]
    for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let path = PathBuf::from(dir);
        if path.is_dir() {
            path_entries.push(path);
        }
    }
    if !path_entries.is_empty() {
        let joined = merge_env_paths(&path_entries, std::env::var_os("PATH").as_deref());
        if let Some(path_val) = joined {
            cmd.env("PATH", path_val);
        }
    }

    let key_path = ltbox_core::app_paths::adb_key_path();
    if key_path.is_file() {
        let vendor = merge_env_paths(&[key_path], std::env::var_os("ADB_VENDOR_KEYS").as_deref());
        if let Some(keys) = vendor {
            cmd.env("ADB_VENDOR_KEYS", keys);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AdbDeviceProbe {
    Ready(String),
    Unauthorized(String),
    Empty,
}

fn parse_adb_devices_output(output: &str) -> Vec<(String, String)> {
    let mut devices = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("List of devices") || trimmed.starts_with('*')
        {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(serial), Some(state)) = (parts.next(), parts.next()) {
            devices.push((serial.to_string(), state.to_string()));
        }
    }
    devices
}

fn clean_non_empty(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Pick the adb serial scrcpy should mirror.
///
/// When LTBox has a selected device, only that serial is ever used: another
/// online device is never substituted for it. Without a selection, a single
/// online device is used; several are left for scrcpy (`-d`) to reject rather
/// than mirroring an arbitrary one.
fn select_adb_device_serial(
    entries: &[(String, String)],
    preferred: Option<&str>,
) -> AdbDeviceProbe {
    if let Some(wanted) = clean_non_empty(preferred) {
        return match entries.iter().find(|(serial, _)| *serial == wanted) {
            Some((serial, state)) if state == "device" => AdbDeviceProbe::Ready(serial.clone()),
            Some((serial, state)) if state == "unauthorized" => {
                AdbDeviceProbe::Unauthorized(serial.clone())
            }
            _ => AdbDeviceProbe::Empty,
        };
    }

    let online: Vec<&str> = entries
        .iter()
        .filter(|(_, state)| state == "device")
        .map(|(serial, _)| serial.as_str())
        .collect();
    match online.as_slice() {
        [only] => AdbDeviceProbe::Ready((*only).to_string()),
        [] => entries
            .iter()
            .find(|(_, state)| state == "unauthorized")
            .map_or(AdbDeviceProbe::Empty, |(serial, _)| {
                AdbDeviceProbe::Unauthorized(serial.clone())
            }),
        _ => AdbDeviceProbe::Empty,
    }
}

fn prepare_adb_for_scrcpy(
    adb_bin: Option<&Path>,
    preferred: Option<&str>,
) -> Result<Option<String>, String> {
    let fallback = clean_non_empty(preferred);
    let Some(adb) = adb_bin else {
        return Ok(fallback);
    };

    if ltbox_device::adb::adb_server_running() {
        let _ = ltbox_device::adb::kill_adb_server();
        std::thread::sleep(Duration::from_millis(300));
    } else {
        std::thread::sleep(Duration::from_millis(200));
    }

    let mut start = hidden_command(adb);
    configure_adb_env(&mut start, Some(adb));
    start.arg("start-server");
    let _ = start.output();

    let mut last_unauth: Option<String> = None;
    for _ in 0..10 {
        let mut cmd = hidden_command(adb);
        configure_adb_env(&mut cmd, Some(adb));
        cmd.arg("devices");
        if let Ok(output) = cmd.output()
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let entries = parse_adb_devices_output(&stdout);
            match select_adb_device_serial(&entries, preferred) {
                AdbDeviceProbe::Ready(serial) => {
                    ltbox_core::live_debug!("[ADBTools] adb device ready for scrcpy: {serial}");
                    return Ok(Some(serial));
                }
                AdbDeviceProbe::Unauthorized(serial) => {
                    last_unauth = Some(serial);
                }
                AdbDeviceProbe::Empty => {}
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    if let Some(serial) = last_unauth {
        return Err(tr_args!(
            "err_adbtools_device_unauthorized",
            serial = serial
        ));
    }
    Ok(fallback)
}

type LogReaderHandle = std::thread::JoinHandle<Vec<String>>;

fn spawn_log_reader<R: io::Read + Send + 'static>(stream: R) -> LogReaderHandle {
    std::thread::spawn(move || {
        let reader = BufReader::new(stream);
        let mut collected = Vec::new();
        for line in reader.lines().map_while(std::result::Result::ok) {
            let trimmed = line.trim().to_string();
            if !trimmed.is_empty() {
                ltbox_core::live!("[scrcpy] {trimmed}");
                collected.push(trimmed);
            }
        }
        collected
    })
}

fn summarize_scrcpy_lines(stdout: &[String], stderr: &[String], status_text: &str) -> String {
    let mut non_empty: Vec<&str> = Vec::new();
    for line in stderr.iter().chain(stdout.iter()) {
        if line.trim().starts_with("ERROR:") {
            return line.trim().to_string();
        }
        if !line.trim().is_empty() {
            non_empty.push(line.as_str());
        }
    }
    if non_empty.is_empty() {
        return status_text.to_string();
    }
    let start = non_empty.len().saturating_sub(3);
    non_empty[start..].join(" | ")
}

/// Run `scrcpy` until its window exits or `stop_requested` terminates it.
pub(crate) fn run_scrcpy_worker(cfg: ScrcpyLaunchConfig) -> Result<(), String> {
    cfg.stop_requested.store(false, Ordering::Relaxed);
    live_tr!("ADBTools", "live_adbtools_scrcpy_starting");

    let resolved_serial = prepare_adb_for_scrcpy(cfg.adb_bin.as_deref(), cfg.serial.as_deref())?;

    let mut cmd = hidden_command(&cfg.scrcpy_bin);
    configure_adb_env(&mut cmd, cfg.adb_bin.as_deref());
    if let Some(dir) = cfg.scrcpy_bin.parent() {
        cmd.current_dir(dir);
        let server = dir.join("scrcpy-server");
        if server.is_file() {
            cmd.env("SCRCPY_SERVER_PATH", &server);
        }
    }
    cmd.arg("--window-title").arg("LTBox - scrcpy");
    cmd.arg("--stay-awake");
    if cfg.tcpip {
        cmd.arg("--tcpip");
        cmd.arg("--video-bit-rate=12M");
        cmd.arg("--max-fps=60");
    } else {
        cmd.arg("--video-bit-rate=20M");
        cmd.arg("--max-fps=120");
    }
    if let Some(serial) = resolved_serial.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(serial);
    } else {
        cmd.arg("-d");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| tr_args!("err_adbtools_scrcpy_launch_failed", error = e.to_string()))?;

    let stdout_handle = child.stdout.take().map(spawn_log_reader);
    let stderr_handle = child.stderr.take().map(spawn_log_reader);

    if let Ok(mut guard) = cfg.child_slot.lock() {
        *guard = Some(child);
    }

    let exit_status = loop {
        std::thread::sleep(Duration::from_millis(150));
        let Ok(mut guard) = cfg.child_slot.lock() else {
            break None;
        };
        let Some(active) = guard.as_mut() else {
            break None;
        };
        match active.try_wait() {
            Ok(Some(status)) => {
                let _ = guard.take();
                break Some(status);
            }
            Ok(None) => continue,
            Err(_) => {
                let _ = guard.take();
                break None;
            }
        }
    };

    let stdout_lines = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr_lines = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();

    // Release adb server's USB interface claim so LTBox's native polling can resume cleanly.
    let _ = ltbox_device::adb::kill_adb_server();
    live_tr!("ADBTools", "live_adbtools_scrcpy_stopped");

    let stopped = cfg.stop_requested.swap(false, Ordering::Relaxed);
    if stopped {
        return Ok(());
    }
    if let Some(status) = exit_status
        && !status.success()
    {
        let fallback_status = format!("exit code {status}");
        let err = summarize_scrcpy_lines(&stdout_lines, &stderr_lines, &fallback_status);
        return Err(tr_args!("err_adbtools_scrcpy_launch_failed", error = err));
    }
    Ok(())
}

/// Switch the active A/B slot (`slot_a` <-> `slot_b`) via EDL without reflashing.
pub(crate) fn switch_slot_edl_worker(
    conn: ConnectionStatus,
    loader: PathBuf,
    target: ltbox_device::edl::FlashSlot,
    reboot_after: bool,
) -> Result<ltbox_device::edl::FlashSlot, String> {
    let slot_name = match target {
        ltbox_device::edl::FlashSlot::A => "slot_a",
        ltbox_device::edl::FlashSlot::B => "slot_b",
    };
    live_tr!("ADBTools", "live_adbtools_switching_slot", slot = slot_name);

    if !matches!(
        conn,
        ConnectionStatus::Adb
            | ConnectionStatus::AdbRecovery
            | ConnectionStatus::Fastboot
            | ConnectionStatus::Edl
    ) {
        return Err(tr("err_adbtools_slot_needs_device"));
    }

    ensure_edl(conn, "ADBTools").map_err(|()| tr("err_edl_transition_failed"))?;
    if !matches!(conn, ConnectionStatus::Edl) {
        std::thread::sleep(Duration::from_secs(2));
    }

    let mut session = open_edl_session(&loader)?;
    session.switch_active_slot(target).map_err(|e| {
        tr_args!(
            "err_adbtools_slot_switch_failed",
            slot = slot_name,
            error = e.to_string()
        )
    })?;
    live_tr!("ADBTools", "live_adbtools_slot_switched", slot = slot_name);

    if reboot_after {
        live_tr!("ADBTools", "live_adbtools_slot_rebooting");
        session.reset_tolerant();
    } else {
        session
            .reset_to_edl()
            .map_err(|e| tr_args!("err_reboot_edl_reset_failed", error = e))?;
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_env_paths_prepends_and_deduplicates() {
        let prepend = [
            PathBuf::from("/custom/adb"),
            PathBuf::from("/opt/homebrew/bin"),
        ];
        let base = std::env::join_paths(["/opt/homebrew/bin", "/usr/bin"]).unwrap();
        let joined = merge_env_paths(&prepend, Some(base.as_os_str())).unwrap();
        let parsed: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/custom/adb"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/bin"),
            ]
        );
    }

    #[test]
    fn parse_adb_devices_and_select_serial() {
        let out = concat!(
            "List of devices attached\n",
            "* daemon not running\n",
            "HA12345\tdevice\n",
            "SER2\tunauthorized\n",
        );
        let entries = parse_adb_devices_output(out);
        assert_eq!(
            entries,
            vec![
                ("HA12345".to_string(), "device".to_string()),
                ("SER2".to_string(), "unauthorized".to_string()),
            ]
        );
        assert_eq!(
            select_adb_device_serial(&entries, Some("HA12345")),
            AdbDeviceProbe::Ready("HA12345".to_string())
        );
        // The selected device is never swapped for another online one.
        assert_eq!(
            select_adb_device_serial(&entries, Some("SER2")),
            AdbDeviceProbe::Unauthorized("SER2".to_string())
        );
        assert_eq!(
            select_adb_device_serial(&entries, Some("MISSING")),
            AdbDeviceProbe::Empty
        );
        assert_eq!(
            select_adb_device_serial(&entries, None),
            AdbDeviceProbe::Ready("HA12345".to_string())
        );
        assert_eq!(
            select_adb_device_serial(&[("SER2".to_string(), "unauthorized".to_string())], None),
            AdbDeviceProbe::Unauthorized("SER2".to_string())
        );
        let two_online = [
            ("A".to_string(), "device".to_string()),
            ("B".to_string(), "device".to_string()),
        ];
        assert_eq!(
            select_adb_device_serial(&two_online, None),
            AdbDeviceProbe::Empty
        );
    }

    #[test]
    fn summarize_scrcpy_lines_surfaces_specific_root_cause() {
        let stderr = vec![
            "INFO: scrcpy 5.0.1".to_string(),
            "ERROR: Device is unauthorized".to_string(),
            "ERROR: Server connection failed".to_string(),
        ];
        assert_eq!(
            summarize_scrcpy_lines(&[], &stderr, "exit 1"),
            "ERROR: Device is unauthorized"
        );
    }

    #[test]
    fn bundled_scrcpy_candidates_include_exe_dir() {
        let exe_dir = Path::new("/app/Contents/MacOS");
        let name = exe_name("scrcpy");
        let candidates = bundled_scrcpy_candidates(exe_dir);
        let expected_beside = exe_dir.join("scrcpy").join(&name);
        assert!(candidates.contains(&expected_beside));
        #[cfg(target_os = "macos")]
        {
            let res_dir = Path::new("/app/Contents/Resources/scrcpy");
            assert!(candidates.contains(&res_dir.join(&name)));
        }
    }
}
