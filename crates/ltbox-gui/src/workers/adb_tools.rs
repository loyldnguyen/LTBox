//! Off-UI-thread workers for ADB Tools: `scrcpy` auto-discovery/download/launch,
//! Android key injection, APK installation, `/sdcard/Download` file push, and A/B slot switch.

use crate::{AndroidKey, ConnectionStatus};
use ltbox_core::{i18n::tr, live_tr, tr_args};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SCRCPY_REPO: &str = "Genymobile/scrcpy";

pub(crate) struct ScrcpyLaunchConfig {
    pub(crate) scrcpy_bin: PathBuf,
    pub(crate) adb_bin: Option<PathBuf>,
    pub(crate) serial: Option<String>,
    pub(crate) turn_screen_off: bool,
    pub(crate) stay_awake: bool,
    pub(crate) no_audio: bool,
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

/// Normalize a user-picked `scrcpy` path (either the binary itself or its folder).
pub(crate) fn normalize_scrcpy_candidate(path: &Path) -> Option<PathBuf> {
    let name = exe_name("scrcpy");
    if path.is_file() {
        Some(path.to_path_buf())
    } else {
        find_file_in_dir(path, &name, 1)
    }
}

/// Find an installed or cached `scrcpy` binary, preferring `custom` if valid.
pub(crate) fn resolve_scrcpy_binary(custom: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = custom.map(str::trim).filter(|s| !s.is_empty())
        && let Some(found) = normalize_scrcpy_candidate(Path::new(raw))
    {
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
            let sdk_adb = home.join("Library/Android/sdk/platform-tools").join(&adb_name);
            if sdk_adb.is_file() {
                return Some(sdk_adb);
            }
        }
    }
    None
}

fn scrcpy_asset_pattern_for_target(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    match (os, arch) {
        ("windows", "x86_64") => Some(("scrcpy-win64-", ".zip")),
        ("windows", "aarch64") => Some(("scrcpy-winarm64-", ".zip")),
        ("macos", "aarch64") => Some(("scrcpy-macos-aarch64-", ".tar.gz")),
        ("macos", "x86_64") => Some(("scrcpy-macos-x86_64-", ".tar.gz")),
        ("linux", "x86_64") => Some(("scrcpy-linux-x86_64-", ".tar.gz")),
        _ => None,
    }
}

fn safe_archive_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn extract_zip_archive(archive_path: &Path, output: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("archive entry {index}: {e}"))?;
        let relative = entry
            .enclosed_name()
            .filter(|path| safe_archive_path(path))
            .ok_or_else(|| format!("archive entry {index} has an unsafe path"))?;
        let destination = output.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&destination, fs::Permissions::from_mode(mode & 0o7777))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn extract_tar_gz_archive(archive_path: &Path, output: &Path) -> Result<(), String> {
    let file = File::open(archive_path).map_err(|e| e.to_string())?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|e| e.to_string())?;
    for (index, entry) in entries.enumerate() {
        let mut entry = entry.map_err(|e| format!("archive entry {index}: {e}"))?;
        let kind = entry.header().entry_type();
        if !kind.is_dir() && !kind.is_file() && !kind.is_symlink() {
            continue;
        }
        let relative = entry
            .path()
            .map_err(|e| format!("archive entry {index}: {e}"))?
            .into_owned();
        if !safe_archive_path(&relative) {
            return Err(format!("archive entry {index} has an unsafe path"));
        }
        let unpacked = entry
            .unpack_in(output)
            .map_err(|e| format!("archive entry {index}: {e}"))?;
        if !unpacked {
            return Err(format!(
                "archive entry {index} escaped the staging directory"
            ));
        }
    }
    Ok(())
}

/// Download the latest official `scrcpy` release for the current OS/arch into LTBox's cache dir.
pub(crate) fn download_scrcpy_worker() -> Result<String, String> {
    let Some((prefix, suffix)) =
        scrcpy_asset_pattern_for_target(std::env::consts::OS, std::env::consts::ARCH)
    else {
        return Err(tr("err_adbtools_scrcpy_unsupported_platform"));
    };

    let gh = ltbox_core::github::GitHubClient::new(SCRCPY_REPO).map_err(|e| e.to_string())?;
    let (asset_name, url) = gh
        .latest_release_asset_where(|n| n.starts_with(prefix) && n.ends_with(suffix))
        .map_err(|e| tr_args!("err_adbtools_scrcpy_download_failed", error = e.to_string()))?;

    live_tr!("ADBTools", "live_adbtools_downloading_scrcpy", name = asset_name);

    let root = scrcpy_cache_dir();
    let archive_path = root.join(&asset_name);
    let agent = ltbox_core::downloader::build_agent();
    ltbox_core::downloader::stream_with_progress(&agent, &url, &archive_path, |_| {})
        .map_err(|e| tr_args!("err_adbtools_scrcpy_download_failed", error = e.to_string()))?;

    let bin_dir = root.join("bin");
    let _ = fs::remove_dir_all(&bin_dir);
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;

    let extract_res = if asset_name.ends_with(".zip") {
        extract_zip_archive(&archive_path, &bin_dir)
    } else {
        extract_tar_gz_archive(&archive_path, &bin_dir)
    };
    let _ = fs::remove_file(&archive_path);
    extract_res?;

    let scrcpy_bin = find_file_in_dir(&bin_dir, &exe_name("scrcpy"), 3)
        .ok_or_else(|| tr("err_adbtools_scrcpy_missing_in_archive"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&scrcpy_bin, fs::Permissions::from_mode(0o755));
        if let Some(adb_bin) = find_file_in_dir(&bin_dir, &exe_name("adb"), 3) {
            let _ = fs::set_permissions(&adb_bin, fs::Permissions::from_mode(0o755));
        }
    }

    let path_str = scrcpy_bin.to_string_lossy().into_owned();
    live_tr!("ADBTools", "live_adbtools_scrcpy_ready", path = path_str);
    Ok(path_str)
}

/// Run `scrcpy` until its window exits or `stop_requested` terminates it.
pub(crate) fn run_scrcpy_worker(cfg: ScrcpyLaunchConfig) -> Result<(), String> {
    cfg.stop_requested.store(false, Ordering::Relaxed);
    live_tr!("ADBTools", "live_adbtools_scrcpy_starting");

    let mut cmd = hidden_command(&cfg.scrcpy_bin);
    cmd.arg("--window-title").arg("LTBox - scrcpy");
    if let Some(serial) = cfg.serial.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(serial);
    }
    if cfg.turn_screen_off {
        cmd.arg("--turn-screen-off");
    }
    if cfg.stay_awake {
        cmd.arg("--stay-awake");
    }
    if cfg.no_audio {
        cmd.arg("--no-audio");
    }
    if let Some(adb) = &cfg.adb_bin {
        cmd.env("ADB", adb);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| tr_args!("err_adbtools_scrcpy_launch_failed", error = e.to_string()))?;

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut out = String::new();
            let _ = stderr.read_to_string(&mut out);
            out
        })
    });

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

    let stderr_text = stderr_handle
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
        let detail = stderr_text.trim();
        let err = if detail.is_empty() {
            format!("exit code {status}")
        } else {
            detail.lines().last().unwrap_or(detail).to_string()
        };
        return Err(tr_args!("err_adbtools_scrcpy_launch_failed", error = err));
    }
    Ok(())
}

fn run_adb_cli(
    adb_bin: Option<&Path>,
    serial: Option<&str>,
    args: &[&str],
) -> Result<String, String> {
    let bin = adb_bin.ok_or_else(|| tr("err_adbtools_adb_cli_missing"))?;
    let mut cmd = hidden_command(bin);
    if let Some(s) = serial.filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(s);
    }
    cmd.args(args);
    let output = cmd.output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        Err(if msg.is_empty() {
            format!("adb failed with {}", output.status)
        } else {
            msg
        })
    }
}

/// Inject an Android keyevent (`Back`, `Home`, `Recents`, `Power`, `VolumeUp`, `VolumeDown`).
pub(crate) fn send_android_key_worker(
    key: AndroidKey,
    scrcpy_running: bool,
    adb_bin: Option<PathBuf>,
    serial: Option<String>,
) -> Result<(), String> {
    let code = key.keycode().to_string();
    if scrcpy_running {
        run_adb_cli(
            adb_bin.as_deref(),
            serial.as_deref(),
            &["shell", "input", "keyevent", &code],
        )
        .map(|_| ())
        .map_err(|e| tr_args!("err_adbtools_key_failed", error = e))
    } else {
        let mut adb = ltbox_device::adb::AdbManager::new();
        if !adb.check_device().unwrap_or(false) {
            return Err(tr("err_no_adb_device_replug"));
        }
        adb.shell(&format!("input keyevent {code}"))
            .map(|_| ())
            .map_err(|e| tr_args!("err_adbtools_key_failed", error = e.to_string()))
    }
}

/// Install one or more `.apk` files over native USB ADB (or `adb` CLI if `scrcpy` is active).
pub(crate) fn install_apks_worker(
    paths: Vec<String>,
    scrcpy_running: bool,
    adb_bin: Option<PathBuf>,
    serial: Option<String>,
) -> Result<usize, String> {
    if paths.is_empty() {
        return Err(tr("err_adbtools_no_files_selected"));
    }
    for raw in &paths {
        if !Path::new(raw).is_file() {
            return Err(tr_args!("err_path_missing", path = raw));
        }
    }

    let mut adb = if scrcpy_running {
        None
    } else {
        let mut mgr = ltbox_device::adb::AdbManager::new();
        if !mgr.check_device().unwrap_or(false) {
            return Err(tr("err_no_adb_device_replug"));
        }
        Some(mgr)
    };

    for raw in &paths {
        let path = Path::new(raw);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        live_tr!("ADBTools", "live_adbtools_installing_apk", name = name);
        let res = if let Some(mgr) = adb.as_mut() {
            mgr.install(raw).map_err(|e| e.to_string())
        } else {
            run_adb_cli(adb_bin.as_deref(), serial.as_deref(), &["install", "-r", raw])
                .map(|_| ())
        };
        if let Err(e) = res {
            let err = tr_args!("err_adbtools_install_apk_failed", name = name, error = e);
            return Err(err);
        }
        live_tr!("ADBTools", "live_adbtools_apk_installed", name = name);
    }
    Ok(paths.len())
}

pub(crate) fn remote_download_path(local: &Path) -> Result<String, String> {
    let name = local
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| tr_args!("err_path_missing", path = local.display()))?;
    Ok(format!("/sdcard/Download/{name}"))
}

pub(crate) fn shell_single_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Push one or more local files into `/sdcard/Download` and notify Android's MediaScanner.
pub(crate) fn push_files_worker(
    paths: Vec<String>,
    scrcpy_running: bool,
    adb_bin: Option<PathBuf>,
    serial: Option<String>,
) -> Result<usize, String> {
    if paths.is_empty() {
        return Err(tr("err_adbtools_no_files_selected"));
    }
    for raw in &paths {
        if !Path::new(raw).is_file() {
            return Err(tr_args!("err_path_missing", path = raw));
        }
    }

    let mut adb = if scrcpy_running {
        run_adb_cli(
            adb_bin.as_deref(),
            serial.as_deref(),
            &["shell", "mkdir", "-p", "/sdcard/Download"],
        )?;
        None
    } else {
        let mut mgr = ltbox_device::adb::AdbManager::new();
        if !mgr.check_device().unwrap_or(false) {
            return Err(tr("err_no_adb_device_replug"));
        }
        let _ = mgr.shell("mkdir -p /sdcard/Download");
        Some(mgr)
    };

    for raw in &paths {
        let local = Path::new(raw);
        let remote = remote_download_path(local)?;
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        live_tr!("ADBTools", "live_adbtools_pushing_file", name = name);
        let res = if let Some(mgr) = adb.as_mut() {
            mgr.push_file(local, &remote).map_err(|e| e.to_string())
        } else {
            run_adb_cli(adb_bin.as_deref(), serial.as_deref(), &["push", raw, &remote])
                .map(|_| ())
        };
        if let Err(e) = res {
            return Err(tr_args!("err_adbtools_push_failed", name = name, error = e));
        }
        let media_cmd = format!(
            "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d {}",
            shell_single_quote(&format!("file://{remote}"))
        );
        if let Some(mgr) = adb.as_mut() {
            let _ = mgr.shell(&media_cmd);
        } else {
            let _ = run_adb_cli(adb_bin.as_deref(), serial.as_deref(), &["shell", &media_cmd]);
        }
        live_tr!("ADBTools", "live_adbtools_file_pushed", name = name);
    }
    Ok(paths.len())
}

/// Switch the active A/B slot (`slot_a` <-> `slot_b`) via Fastboot without reflashing.
pub(crate) fn switch_slot_worker(
    conn: ConnectionStatus,
    target: ltbox_device::edl::FlashSlot,
    reboot_after: bool,
) -> Result<ltbox_device::edl::FlashSlot, String> {
    let slot_name = match target {
        ltbox_device::edl::FlashSlot::A => "slot_a",
        ltbox_device::edl::FlashSlot::B => "slot_b",
    };
    live_tr!("ADBTools", "live_adbtools_switching_slot", slot = slot_name);

    let mut fb = match conn {
        ConnectionStatus::Adb | ConnectionStatus::AdbRecovery => {
            let mut adb = ltbox_device::adb::AdbManager::new();
            if !adb.check_device().unwrap_or(false) {
                return Err(tr("err_no_adb_device_replug"));
            }
            adb.reboot("bootloader")
                .map_err(|e| tr_args!("err_reboot_adb_failed", error = e))?;
            drop(adb);
            std::thread::sleep(Duration::from_secs(1));
            ltbox_device::fastboot::FastbootDevice::wait_for_device_within(Duration::from_secs(60))
                .map_err(|e| tr_args!("err_fastboot_open_failed", error = e))?
        }
        ConnectionStatus::Fastboot => ltbox_device::fastboot::FastbootDevice::open()
            .map_err(|e| tr_args!("err_fastboot_open_failed", error = e))?,
        _ => return Err(tr("err_adbtools_slot_needs_adb_or_fastboot")),
    };

    let cmd_name = format!("set_active{}", target.suffix());
    fb.set_active_slot(target)
        .map_err(|e| tr_args!("err_fastboot_command_failed", command = cmd_name, error = e))?;
    live_tr!("ADBTools", "live_adbtools_slot_switched", slot = slot_name);

    if reboot_after {
        fb.reboot()
            .map_err(|e| tr_args!("err_fastboot_command_failed", command = "reboot", error = e))?;
        live_tr!("ADBTools", "live_adbtools_slot_rebooting");
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_download_path_places_file_under_sdcard_download() {
        assert_eq!(
            remote_download_path(Path::new("/tmp/my app.zip")).unwrap(),
            "/sdcard/Download/my app.zip"
        );
    }

    #[test]
    fn shell_single_quote_escapes_embedded_quotes() {
        assert_eq!(shell_single_quote("it's ok.apk"), "'it'\\''s ok.apk'");
    }

    #[test]
    fn android_key_codes_match_standard_values() {
        assert_eq!(AndroidKey::Back.keycode(), 4);
        assert_eq!(AndroidKey::Home.keycode(), 3);
        assert_eq!(AndroidKey::Recents.keycode(), 187);
        assert_eq!(AndroidKey::Power.keycode(), 26);
        assert_eq!(AndroidKey::VolumeDown.keycode(), 25);
        assert_eq!(AndroidKey::VolumeUp.keycode(), 24);
    }

    #[test]
    fn scrcpy_asset_pattern_covers_supported_platforms() {
        assert_eq!(
            scrcpy_asset_pattern_for_target("windows", "x86_64"),
            Some(("scrcpy-win64-", ".zip"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("windows", "aarch64"),
            Some(("scrcpy-winarm64-", ".zip"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("macos", "aarch64"),
            Some(("scrcpy-macos-aarch64-", ".tar.gz"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("macos", "x86_64"),
            Some(("scrcpy-macos-x86_64-", ".tar.gz"))
        );
        assert_eq!(
            scrcpy_asset_pattern_for_target("linux", "x86_64"),
            Some(("scrcpy-linux-x86_64-", ".tar.gz"))
        );
        assert!(scrcpy_asset_pattern_for_target("linux", "aarch64").is_none());
    }
}
