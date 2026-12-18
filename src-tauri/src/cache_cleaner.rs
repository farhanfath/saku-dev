use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::State;
use uuid::Uuid;

#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::ShellExecuteW;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomFolder {
    pub id: String,
    pub name: String,
    pub path: String,
    pub cleanable: bool,
}

#[derive(Debug, Clone)]
struct CacheTarget {
    id: String,
    name: String,
    category: &'static str,
    path: PathBuf,
    cleanable: bool,
    custom: bool,
    keep_root: bool,
    hint_command: Option<String>,
    description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheItemResult {
    pub id: String,
    pub name: String,
    pub category: String,
    pub path: String,
    pub drive: String,
    pub bytes: u64,
    pub file_count: u64,
    pub exists: bool,
    pub cleanable: bool,
    pub custom: bool,
    pub access_denied: bool,
    pub hint_command: Option<String>,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveSummary {
    pub drive: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub drives: Vec<DriveSummary>,
    pub items: Vec<CacheItemResult>,
    pub temp_bytes: u64,
    pub dev_bytes: u64,
    pub info_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanItemReport {
    pub id: String,
    pub name: String,
    pub freed_bytes: u64,
    pub removed_entries: u64,
    pub skipped_locked: u64,
    pub skipped_denied: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanSummary {
    pub items: Vec<CleanItemReport>,
    pub total_freed_bytes: u64,
    pub total_skipped_locked: u64,
    pub total_skipped_denied: u64,
    pub report: ScanReport,
}

pub struct CacheCleanerState {
    config_path: PathBuf,
    custom_folders: Mutex<Vec<CustomFolder>>,
    busy: Arc<AtomicBool>,
}

struct BusyGuard(Arc<AtomicBool>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl CacheCleanerState {
    pub fn new(config_path: PathBuf) -> Self {
        let loaded = load_custom_folders(&config_path);
        Self {
            config_path,
            custom_folders: Mutex::new(loaded),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    fn try_acquire_busy(&self) -> Result<BusyGuard, String> {
        self.busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| BusyGuard(Arc::clone(&self.busy)))
            .map_err(|_| "Pemindaian atau pembersihan cache sedang berjalan.".to_string())
    }

    fn snapshot_custom(&self) -> Result<Vec<CustomFolder>, String> {
        self.custom_folders
            .lock()
            .map(|list| list.clone())
            .map_err(|_| "Daftar folder pantauan tidak tersedia.".to_string())
    }
}

fn load_custom_folders(path: &Path) -> Vec<CustomFolder> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<CustomFolder>>(&raw).unwrap_or_default()
}

fn save_custom_folders(path: &Path, folders: &[CustomFolder]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Tidak bisa menyiapkan folder konfigurasi: {err}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_string_pretty(folders)
        .map_err(|err| format!("Tidak bisa menyimpan daftar folder: {err}"))?;
    fs::write(&tmp, data)
        .map_err(|err| format!("Tidak bisa menulis konfigurasi sementara: {err}"))?;
    if path.exists() {
        fs::remove_file(path)
            .map_err(|err| format!("Tidak bisa memperbarui file konfigurasi: {err}"))?;
    }
    fs::rename(&tmp, path)
        .map_err(|err| format!("Tidak bisa menyelesaikan penyimpanan konfigurasi: {err}"))?;
    Ok(())
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

pub fn normalize_key(path: &Path) -> String {
    let cleaned = strip_verbatim(path);
    let text = cleaned.to_string_lossy().replace('/', "\\");
    let trimmed = text.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{}\\", trimmed.to_ascii_uppercase())
    } else {
        trimmed.to_ascii_uppercase()
    }
}

fn extract_drive(path: &Path) -> String {
    let cleaned = strip_verbatim(path);
    let text = cleaned.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("{}:", (bytes[0] as char).to_ascii_uppercase())
    } else {
        String::new()
    }
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn list_fixed_drives() -> Vec<DriveSummary> {
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for i in 0..26u32 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root_str = format!("{letter}:\\");
        let wide: Vec<u16> = root_str.encode_utf16().chain(Some(0)).collect();
        let dtype = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if dtype != DRIVE_FIXED {
            continue;
        }
        let mut free_avail: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail,
                &mut total_bytes,
                &mut total_free,
            )
        };
        if ok != 0 && total_bytes > 0 {
            let used_bytes = total_bytes.saturating_sub(free_avail);
            drives.push(DriveSummary {
                drive: format!("{letter}:"),
                total_bytes,
                free_bytes: free_avail,
                used_bytes,
                reclaimable_bytes: 0,
            });
        }
    }
    drives
}

#[cfg(not(windows))]
fn list_fixed_drives() -> Vec<DriveSummary> {
    Vec::new()
}

fn build_preset_targets(fixed_drives: &[DriveSummary]) -> Vec<CacheTarget> {
    let mut targets = Vec::new();
    let local_app = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let user_profile = env::var_os("USERPROFILE").map(PathBuf::from);
    let win_dir = env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let program_data = env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));

    // 1. Temp & Log
    if let Some(ref local) = local_app {
        targets.push(CacheTarget {
            id: "preset-user-temp".into(),
            name: "User Temp".into(),
            category: "temp",
            path: local.join("Temp"),
            cleanable: true,
            custom: false,
            keep_root: true,
            hint_command: None,
            description: "File sementara aplikasi dan installer pengguna.".into(),
        });
    }
    targets.push(CacheTarget {
        id: "preset-win-temp".into(),
        name: "Windows Temp".into(),
        category: "temp",
        path: win_dir.join("Temp"),
        cleanable: true,
        custom: false,
        keep_root: true,
        hint_command: None,
        description: "File sementara sistem Windows (sebagian mungkin butuh izin Admin).".into(),
    });
    targets.push(CacheTarget {
        id: "preset-root-tmp".into(),
        name: "Folder C:\\tmp".into(),
        category: "temp",
        path: PathBuf::from(r"C:\tmp"),
        cleanable: true,
        custom: false,
        keep_root: true,
        hint_command: None,
        description: "Folder sementara di root drive C.".into(),
    });
    if let Some(ref local) = local_app {
        targets.push(CacheTarget {
            id: "preset-crashdumps".into(),
            name: "CrashDumps Aplikasi".into(),
            category: "temp",
            path: local.join("CrashDumps"),
            cleanable: true,
            custom: false,
            keep_root: true,
            hint_command: None,
            description: "Dump memori saat aplikasi Windows berhenti mendadak.".into(),
        });
    }
    targets.push(CacheTarget {
        id: "preset-wer".into(),
        name: "Windows Error Reporting".into(),
        category: "temp",
        path: program_data.join("Microsoft").join("Windows").join("WER"),
        cleanable: true,
        custom: false,
        keep_root: true,
        hint_command: None,
        description: "Laporan error dan diagnostik bawaan Windows.".into(),
    });
    if let Some(ref local) = local_app {
        targets.push(CacheTarget {
            id: "preset-epic-crashes".into(),
            name: "Crash Dump Epic Games".into(),
            category: "temp",
            path: local
                .join("EpicGamesLauncher")
                .join("Saved")
                .join("Crashes"),
            cleanable: true,
            custom: false,
            keep_root: true,
            hint_command: None,
            description: "File crash dump dari Epic Games Launcher.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-epic-logs".into(),
            name: "Log Epic Online Services".into(),
            category: "temp",
            path: local
                .join("Epic Games")
                .join("Epic Online Services")
                .join("MainService")
                .join("Logs"),
            cleanable: true,
            custom: false,
            keep_root: true,
            hint_command: None,
            description: "Log layanan latar belakang Epic Online Services.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-overwolf-dumps".into(),
            name: "Crash Dump Overwolf".into(),
            category: "temp",
            path: local.join("Overwolf").join("CrashDumps"),
            cleanable: true,
            custom: false,
            keep_root: true,
            hint_command: None,
            description: "File crash dump Overwolf.".into(),
        });
    }

    // 2. Cache Developer
    if let Some(ref local) = local_app {
        targets.push(CacheTarget {
            id: "preset-npm".into(),
            name: "npm cache".into(),
            category: "dev",
            path: local.join("npm-cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Arsip paket npm; akan diunduh ulang otomatis saat dibutuhkan.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-pnpm-cache".into(),
            name: "pnpm cache".into(),
            category: "dev",
            path: local.join("pnpm-cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache metadata dan unduhan pnpm.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-yarn".into(),
            name: "Yarn cache".into(),
            category: "dev",
            path: local.join("Yarn").join("Cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache paket Yarn lokal.".into(),
        });
    }
    if let Some(ref home) = user_profile {
        targets.push(CacheTarget {
            id: "preset-gradle".into(),
            name: "Gradle caches".into(),
            category: "dev",
            path: home.join(".gradle").join("caches"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache build dan dependensi Gradle (Android/Java/Kotlin).".into(),
        });
    }
    if let Some(ref local) = local_app {
        targets.push(CacheTarget {
            id: "preset-uv".into(),
            name: "uv cache".into(),
            category: "dev",
            path: local.join("uv").join("cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache paket Python dari uv.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-pip".into(),
            name: "pip cache".into(),
            category: "dev",
            path: local.join("pip").join("cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache unduhan wheel dan arsip pip Python.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-pub".into(),
            name: "Pub cache (Flutter/Dart)".into(),
            category: "dev",
            path: local.join("Pub").join("Cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache paket Dart dan Flutter.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-go-build".into(),
            name: "Go build cache".into(),
            category: "dev",
            path: local.join("go-build"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache artefak kompilasi Go.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-nuget".into(),
            name: "NuGet v3 cache".into(),
            category: "dev",
            path: local.join("NuGet").join("v3-cache"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache HTTP NuGet untuk proyek .NET.".into(),
        });
    }
    if let Some(ref home) = user_profile {
        targets.push(CacheTarget {
            id: "preset-cargo".into(),
            name: "Cargo registry".into(),
            category: "dev",
            path: home.join(".cargo").join("registry"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Cache crate Rust dari Cargo.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-maven".into(),
            name: "Maven repository".into(),
            category: "dev",
            path: home.join(".m2").join("repository"),
            cleanable: true,
            custom: false,
            keep_root: false,
            hint_command: None,
            description: "Repositori lokal dependensi Maven.".into(),
        });
    }

    // 3. Info Saja (tidak dihapus otomatis)
    if let Some(ref local) = local_app {
        targets.push(CacheTarget {
            id: "preset-docker".into(),
            name: "Docker Desktop / WSL".into(),
            category: "info",
            path: local.join("Docker"),
            cleanable: false,
            custom: false,
            keep_root: true,
            hint_command: Some("docker system prune".into()),
            description: "Virtual disk image/container Docker. Bersihkan lewat CLI Docker.".into(),
        });
        targets.push(CacheTarget {
            id: "preset-pnpm-store-local".into(),
            name: "pnpm store (Local)".into(),
            category: "info",
            path: local.join("pnpm").join("store"),
            cleanable: false,
            custom: false,
            keep_root: true,
            hint_command: Some("pnpm store prune".into()),
            description: "Store hardlink pnpm. Gunakan pnpm store prune agar proyek tetap aman."
                .into(),
        });
        targets.push(CacheTarget {
            id: "preset-jetbrains".into(),
            name: "JetBrains cache".into(),
            category: "info",
            path: local.join("JetBrains"),
            cleanable: false,
            custom: false,
            keep_root: true,
            hint_command: None,
            description: "Index dan cache IDE JetBrains. Bersihkan lewat Invalidate Caches di IDE."
                .into(),
        });
    }

    // Auto-detect <DRIVE>:\.pnpm-store on fixed drives (e.g., D:\.pnpm-store)
    for d in fixed_drives {
        let candidate = PathBuf::from(format!(r"{}\.pnpm-store", d.drive));
        if candidate.is_dir() {
            let drive_lower = d.drive.trim_end_matches(':').to_ascii_lowercase();
            targets.push(CacheTarget {
                id: format!("preset-pnpm-store-{drive_lower}"),
                name: format!("pnpm store ({})", d.drive),
                category: "info",
                path: candidate,
                cleanable: false,
                custom: false,
                keep_root: true,
                hint_command: Some("pnpm store prune".into()),
                description: format!(
                    "Store hardlink pnpm di {}. Gunakan pnpm store prune agar proyek tetap aman.",
                    d.drive
                ),
            });
        }
    }

    targets
}

fn all_targets(fixed_drives: &[DriveSummary], custom: &[CustomFolder]) -> Vec<CacheTarget> {
    let mut list = build_preset_targets(fixed_drives);
    for c in custom {
        list.push(CacheTarget {
            id: c.id.clone(),
            name: c.name.clone(),
            category: if c.cleanable { "temp" } else { "info" },
            path: PathBuf::from(&c.path),
            cleanable: c.cleanable,
            custom: true,
            keep_root: true,
            hint_command: None,
            description: if c.cleanable {
                "Folder pantauan custom (isi dibersihkan, folder induk tetap dipertahankan).".into()
            } else {
                "Folder pantauan custom (hanya pantau ukuran).".into()
            },
        });
    }
    list
}

pub fn scan_directory_size(root: &Path) -> (u64, u64, bool, bool) {
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return (0, 0, false, false);
    };
    if !root_meta.is_dir() || is_reparse_point(&root_meta) {
        return (0, 0, false, false);
    }

    let mut total_bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let mut access_denied = false;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                if err.kind() == ErrorKind::PermissionDenied {
                    access_denied = true;
                }
                continue;
            }
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if is_reparse_point(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                file_count = file_count.saturating_add(1);
            }
        }
    }

    (total_bytes, file_count, true, access_denied)
}

fn scan_target(target: &CacheTarget) -> CacheItemResult {
    let (bytes, file_count, exists, access_denied) = scan_directory_size(&target.path);
    CacheItemResult {
        id: target.id.clone(),
        name: target.name.clone(),
        category: target.category.to_string(),
        path: target.path.to_string_lossy().to_string(),
        drive: extract_drive(&target.path),
        bytes,
        file_count,
        exists,
        cleanable: target.cleanable,
        custom: target.custom,
        access_denied,
        hint_command: target.hint_command.clone(),
        description: target.description.clone(),
    }
}

fn run_full_scan(custom: &[CustomFolder]) -> ScanReport {
    let mut drives = list_fixed_drives();
    let targets = all_targets(&drives, custom);

    let mut items = Vec::with_capacity(targets.len());
    let mut temp_bytes = 0u64;
    let mut dev_bytes = 0u64;
    let mut info_bytes = 0u64;
    let mut reclaim_by_drive: HashMap<String, u64> = HashMap::new();

    for target in &targets {
        let item = scan_target(target);
        if item.exists {
            match item.category.as_str() {
                "temp" => temp_bytes = temp_bytes.saturating_add(item.bytes),
                "dev" => dev_bytes = dev_bytes.saturating_add(item.bytes),
                _ => info_bytes = info_bytes.saturating_add(item.bytes),
            }
            if item.cleanable {
                *reclaim_by_drive.entry(item.drive.clone()).or_insert(0) += item.bytes;
            }
        }
        items.push(item);
    }

    for drive in &mut drives {
        drive.reclaimable_bytes = reclaim_by_drive.get(&drive.drive).copied().unwrap_or(0);
    }

    ScanReport {
        drives,
        items,
        temp_bytes,
        dev_bytes,
        info_bytes,
        reclaimable_bytes: temp_bytes.saturating_add(dev_bytes),
    }
}

pub fn clean_directory_contents(
    root: &Path,
    keep_root: bool,
) -> (u64, u64, u64, u64, Option<String>) {
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return (0, 0, 0, 0, None);
    };
    if !root_meta.is_dir() {
        return (0, 0, 0, 0, Some("Path bukan folder yang valid.".into()));
    }
    if is_reparse_point(&root_meta) {
        return (
            0,
            0,
            0,
            0,
            Some("Folder berupa symlink/junction dilewati demi keamanan.".into()),
        );
    }

    let mut freed_bytes = 0u64;
    let mut removed_entries = 0u64;
    let mut skipped_locked = 0u64;
    let mut skipped_denied = 0u64;

    clean_recursive(
        root,
        true,
        &mut freed_bytes,
        &mut removed_entries,
        &mut skipped_locked,
        &mut skipped_denied,
    );

    if !keep_root && skipped_locked == 0 && skipped_denied == 0 {
        let _ = fs::remove_dir(root);
    }

    (
        freed_bytes,
        removed_entries,
        skipped_locked,
        skipped_denied,
        None,
    )
}

fn clean_recursive(
    dir: &Path,
    is_root: bool,
    freed_bytes: &mut u64,
    removed_entries: &mut u64,
    skipped_locked: &mut u64,
    skipped_denied: &mut u64,
) {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) => {
            if err.kind() == ErrorKind::PermissionDenied {
                *skipped_denied += 1;
            } else {
                *skipped_locked += 1;
            }
            return;
        }
    };

    for entry in entries.flatten() {
        let entry_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };

        // Never traverse into symlinks or Windows junctions
        if is_reparse_point(&meta) {
            continue;
        }

        if meta.is_dir() {
            clean_recursive(
                &entry_path,
                false,
                freed_bytes,
                removed_entries,
                skipped_locked,
                skipped_denied,
            );
            match fs::remove_dir(&entry_path) {
                Ok(()) => *removed_entries += 1,
                Err(err) => {
                    if err.kind() == ErrorKind::PermissionDenied {
                        *skipped_denied += 1;
                    } else if err.kind() != ErrorKind::DirectoryNotEmpty {
                        *skipped_locked += 1;
                    }
                }
            }
        } else {
            let size = meta.len();
            match fs::remove_file(&entry_path) {
                Ok(()) => {
                    *freed_bytes = freed_bytes.saturating_add(size);
                    *removed_entries += 1;
                }
                Err(err) => {
                    // On Windows, read-only files return PermissionDenied; retry after clearing readonly.
                    if err.kind() == ErrorKind::PermissionDenied {
                        let mut perms = meta.permissions();
                        if perms.readonly() {
                            #[allow(clippy::permissions_set_readonly_false)]
                            perms.set_readonly(false);
                            if fs::set_permissions(&entry_path, perms).is_ok()
                                && fs::remove_file(&entry_path).is_ok()
                            {
                                *freed_bytes = freed_bytes.saturating_add(size);
                                *removed_entries += 1;
                                continue;
                            }
                        }
                        *skipped_denied += 1;
                    } else {
                        *skipped_locked += 1;
                    }
                }
            }
        }
    }

    let _ = is_root;
}

pub fn validate_custom_folder_path(
    raw_path: &str,
    existing_keys: &HashSet<String>,
) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("Pilih folder terlebih dahulu.".into());
    }
    let candidate = PathBuf::from(trimmed);
    let meta = fs::symlink_metadata(&candidate)
        .map_err(|_| "Folder tidak ditemukan atau tidak dapat diakses.".to_string())?;
    if !meta.is_dir() {
        return Err("Path yang dipilih harus berupa folder.".into());
    }
    if is_reparse_point(&meta) {
        return Err("Folder berupa symlink/junction tidak didukung demi keamanan.".into());
    }

    let canonical = fs::canonicalize(&candidate)
        .map(|p| strip_verbatim(&p))
        .unwrap_or(candidate);

    // Must not be a drive root (e.g., C:\ or D:\)
    let normal_components = canonical
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    if normal_components == 0 {
        return Err("Root drive (seperti C:\\ atau D:\\) tidak boleh ditambahkan.".into());
    }

    let key = normalize_key(&canonical);

    // Block Windows directory and everything inside it
    let win_dir = env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let win_key = normalize_key(&win_dir);
    if key == win_key || key.starts_with(&format!("{win_key}\\")) {
        return Err("Folder sistem Windows tidak boleh ditambahkan sebagai folder custom.".into());
    }

    // Block critical top-level system and personal root folders
    let mut blocked_exact = Vec::new();
    for var in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(val) = env::var_os(var) {
            let p = PathBuf::from(val);
            blocked_exact.push(normalize_key(&p));
        }
    }
    if let Some(home) = env::var_os("USERPROFILE").map(PathBuf::from) {
        for sub in [
            "Desktop",
            "Documents",
            "Downloads",
            "Pictures",
            "Videos",
            "Music",
            "OneDrive",
            "AppData",
        ] {
            blocked_exact.push(normalize_key(&home.join(sub)));
        }
        if let Some(users_root) = home.parent() {
            blocked_exact.push(normalize_key(users_root));
        }
    }
    for fixed in [
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        r"C:\ProgramData",
        r"C:\Users",
    ] {
        blocked_exact.push(normalize_key(Path::new(fixed)));
    }

    if blocked_exact.iter().any(|b| b == &key) {
        return Err(
            "Folder induk sistem atau profil pengguna dilindungi dan tidak boleh ditambahkan."
                .into(),
        );
    }

    if existing_keys.contains(&key) {
        return Err("Folder ini sudah ada di daftar pantauan.".into());
    }

    Ok(canonical)
}

#[cfg(windows)]
fn open_folder_in_explorer(path: &Path) -> Result<(), String> {
    if !path.is_dir() {
        return Err("Folder tidak ditemukan di perangkat.".into());
    }
    let clean = strip_verbatim(path);
    let wide_verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let wide_path: Vec<u16> = clean
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide_verb.as_ptr(),
            wide_path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    if (res as isize) <= 32 {
        return Err("Tidak bisa membuka folder di Windows Explorer.".into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_folder_in_explorer(_path: &Path) -> Result<(), String> {
    Err("Fitur buka di Explorer hanya tersedia di Windows.".into())
}

#[tauri::command]
pub async fn scan_cache_items(state: State<'_, CacheCleanerState>) -> Result<ScanReport, String> {
    let guard = state.try_acquire_busy()?;
    let custom = state.snapshot_custom()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        run_full_scan(&custom)
    })
    .await
    .map_err(|err| format!("Pemindaian gagal diselesaikan: {err}"))
}

#[tauri::command]
pub async fn clean_cache_items(
    ids: Vec<String>,
    state: State<'_, CacheCleanerState>,
) -> Result<CleanSummary, String> {
    if ids.is_empty() {
        return Err("Pilih minimal satu folder cache untuk dibersihkan.".into());
    }
    let guard = state.try_acquire_busy()?;
    let custom = state.snapshot_custom()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let drives = list_fixed_drives();
        let targets = all_targets(&drives, &custom);
        let id_set: HashSet<String> = ids.into_iter().collect();

        let mut item_reports = Vec::new();
        let mut total_freed = 0u64;
        let mut total_locked = 0u64;
        let mut total_denied = 0u64;

        for target in targets.iter().filter(|t| id_set.contains(&t.id)) {
            if !target.cleanable {
                item_reports.push(CleanItemReport {
                    id: target.id.clone(),
                    name: target.name.clone(),
                    freed_bytes: 0,
                    removed_entries: 0,
                    skipped_locked: 0,
                    skipped_denied: 0,
                    error: Some(
                        "Item ini berstatus Info Saja dan tidak dibersihkan otomatis.".into(),
                    ),
                });
                continue;
            }
            let (freed, removed, locked, denied, error) =
                clean_directory_contents(&target.path, target.keep_root);
            total_freed = total_freed.saturating_add(freed);
            total_locked = total_locked.saturating_add(locked);
            total_denied = total_denied.saturating_add(denied);
            item_reports.push(CleanItemReport {
                id: target.id.clone(),
                name: target.name.clone(),
                freed_bytes: freed,
                removed_entries: removed,
                skipped_locked: locked,
                skipped_denied: denied,
                error,
            });
        }

        let report = run_full_scan(&custom);
        CleanSummary {
            items: item_reports,
            total_freed_bytes: total_freed,
            total_skipped_locked: total_locked,
            total_skipped_denied: total_denied,
            report,
        }
    })
    .await
    .map_err(|err| format!("Pembersihan gagal diselesaikan: {err}"))
}

#[tauri::command]
pub async fn add_custom_cache_folder(
    name: Option<String>,
    path: String,
    cleanable: bool,
    state: State<'_, CacheCleanerState>,
) -> Result<ScanReport, String> {
    let guard = state.try_acquire_busy()?;
    let drives = list_fixed_drives();
    let mut custom = state.snapshot_custom()?;

    let existing_keys: HashSet<String> = all_targets(&drives, &custom)
        .into_iter()
        .map(|t| normalize_key(&t.path))
        .collect();

    let validated = validate_custom_folder_path(&path, &existing_keys)?;
    let fallback_name = validated
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| validated.to_string_lossy().to_string());
    let final_name = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or(fallback_name);

    let entry = CustomFolder {
        id: format!("custom-{}", Uuid::new_v4()),
        name: final_name,
        path: validated.to_string_lossy().to_string(),
        cleanable,
    };

    custom.push(entry);
    save_custom_folders(&state.config_path, &custom)?;
    {
        let mut locked = state
            .custom_folders
            .lock()
            .map_err(|_| "Tidak bisa memperbarui daftar folder.".to_string())?;
        *locked = custom.clone();
    }

    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        run_full_scan(&custom)
    })
    .await
    .map_err(|err| format!("Pemindaian ulang gagal: {err}"))
}

#[tauri::command]
pub async fn remove_custom_cache_folder(
    id: String,
    state: State<'_, CacheCleanerState>,
) -> Result<ScanReport, String> {
    let guard = state.try_acquire_busy()?;
    let mut custom = state.snapshot_custom()?;
    let before = custom.len();
    custom.retain(|c| c.id != id);
    if custom.len() == before {
        return Err("Folder custom tidak ditemukan.".into());
    }
    save_custom_folders(&state.config_path, &custom)?;
    {
        let mut locked = state
            .custom_folders
            .lock()
            .map_err(|_| "Tidak bisa memperbarui daftar folder.".to_string())?;
        *locked = custom.clone();
    }

    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        run_full_scan(&custom)
    })
    .await
    .map_err(|err| format!("Pemindaian ulang gagal: {err}"))
}

#[tauri::command]
pub fn open_cache_folder(id: String, state: State<'_, CacheCleanerState>) -> Result<(), String> {
    let custom = state.snapshot_custom()?;
    let drives = list_fixed_drives();
    let targets = all_targets(&drives, &custom);
    let target = targets
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| "Folder cache tidak dikenali.".to_string())?;
    open_folder_in_explorer(&target.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("saku-cache-test-{tag}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scans_and_cleans_nested_directory_keeping_root() {
        let root = temp_test_dir("keep-root");
        let sub = root.join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(root.join("a.log"), vec![1u8; 1024]).unwrap();
        fs::write(sub.join("b.tmp"), vec![2u8; 2048]).unwrap();

        let (bytes, count, exists, denied) = scan_directory_size(&root);
        assert!(exists);
        assert!(!denied);
        assert_eq!(bytes, 3072);
        assert_eq!(count, 2);

        let (freed, removed, locked, skipped_denied, err) = clean_directory_contents(&root, true);
        assert!(err.is_none());
        assert_eq!(freed, 3072);
        assert!(removed >= 3);
        assert_eq!(locked, 0);
        assert_eq!(skipped_denied, 0);
        assert!(
            root.is_dir(),
            "root directory must be preserved when keep_root=true"
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleans_directory_and_removes_root_when_keep_root_is_false() {
        let root = temp_test_dir("remove-root");
        fs::write(root.join("cache.bin"), vec![9u8; 512]).unwrap();

        let (freed, _removed, locked, denied, err) = clean_directory_contents(&root, false);
        assert!(err.is_none());
        assert_eq!(freed, 512);
        assert_eq!(locked, 0);
        assert_eq!(denied, 0);
        assert!(
            !root.exists(),
            "root should be removed when keep_root=false and clean"
        );
    }

    #[test]
    fn clears_readonly_files_during_cleanup() {
        let root = temp_test_dir("readonly");
        let f = root.join("locked-ro.dat");
        fs::write(&f, vec![7u8; 256]).unwrap();
        let mut perms = fs::metadata(&f).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&f, perms).unwrap();

        let (freed, _removed, locked, denied, err) = clean_directory_contents(&root, true);
        assert!(err.is_none());
        assert_eq!(freed, 256);
        assert_eq!(locked, 0);
        assert_eq!(denied, 0);
        assert!(!f.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn blocks_system_and_root_paths_for_custom_folders() {
        let existing = HashSet::new();
        assert!(validate_custom_folder_path(r"C:\", &existing).is_err());
        assert!(validate_custom_folder_path(r"C:\Windows", &existing).is_err());
        assert!(validate_custom_folder_path(r"C:\Windows\System32", &existing).is_err());
        assert!(validate_custom_folder_path(r"C:\Program Files", &existing).is_err());
        assert!(validate_custom_folder_path(r"C:\Users", &existing).is_err());
        if let Some(home) = env::var_os("USERPROFILE") {
            assert!(validate_custom_folder_path(&home.to_string_lossy(), &existing).is_err());
        }
    }

    #[test]
    fn allows_valid_custom_folder_and_rejects_duplicate() {
        let dir = temp_test_dir("custom-valid");
        let mut existing = HashSet::new();
        let ok = validate_custom_folder_path(&dir.to_string_lossy(), &existing);
        assert!(ok.is_ok());

        existing.insert(normalize_key(&ok.unwrap()));
        let dup = validate_custom_folder_path(&dir.to_string_lossy(), &existing);
        assert!(dup.is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persists_and_loads_custom_folders_json() {
        let dir = temp_test_dir("config");
        let cfg = dir.join("cache-folders.json");
        let items = vec![CustomFolder {
            id: "custom-1".into(),
            name: "Proyek Temp".into(),
            path: dir.to_string_lossy().to_string(),
            cleanable: true,
        }];
        save_custom_folders(&cfg, &items).unwrap();
        let loaded = load_custom_folders(&cfg);
        assert_eq!(loaded, items);

        let _ = fs::remove_dir_all(&dir);
    }
}
