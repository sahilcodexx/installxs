use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use walkdir::WalkDir;

use crate::distro::{detect_distro, PackageManagerKind};
use crate::installer::slugify;
use crate::models::InstalledApp;
use crate::runner::{self, ProgressSnapshot};

const MIN_STALE_CACHE_BYTES: u64 = 5 * 1024 * 1024;
const MAX_CACHE_WALK_ENTRIES: usize = 50_000;

const PROTECTED_CACHE_DIRS: &[&str] = &[
    "fontconfig",
    "mesa_shader_cache",
    "mesa_shader_cache_db",
    "radv_builtin_shaders",
    "nvidia",
    "pip",
    "uv",
    "cargo",
    "rustup",
    "go-build",
    "yay",
    "paru",
    "pacman",
    "thumbnails",
    "mozilla",
    "chromium",
    "google-chrome",
    "brave",
    "dconf",
    "gstreamer-1.0",
    "qtshadercache",
    "npm",
    "pnpm",
    "yarn",
    "zig",
    "tracker3",
    "wallpaper",
    "hypr",
    "kde",
    "plasma",
    "ksvg-elements",
    "icon-theme.cache",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanCategory {
    PackageCache,
    OrphanPackages,
    UnusedFlatpaks,
    StaleUserCache,
}

#[derive(Debug, Clone)]
pub struct CleanTarget {
    pub title: String,
    pub detail: String,
    pub size_bytes: u64,
    pub category: CleanCategory,
    pub path: Option<PathBuf>,
    pub packages: Vec<String>,
}

fn dir_size_limited(root: &Path, cancel: Option<&Arc<AtomicBool>>) -> u64 {
    let mut total = 0u64;
    for (idx, entry) in WalkDir::new(root).into_iter().flatten().enumerate() {
        if idx >= MAX_CACHE_WALK_ENTRIES || runner::is_cancelled(cancel) {
            break;
        }
        if entry.file_type().is_file() {
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn collect_installed_cache_keys(apps: &[InstalledApp]) -> HashSet<String> {
    let mut keys = HashSet::new();
    for app in apps {
        keys.insert(app.name.to_lowercase());
        keys.insert(slugify(&app.name));
        keys.insert(app.name.to_lowercase().replace(' ', ""));
        if let Some(ref pkg) = app.package_name {
            keys.insert(pkg.to_lowercase());
            keys.insert(slugify(pkg));
        }
        if let Some(ref exec) = app.exec {
            if let Some(bin) = exec.trim_start_matches('"').split(['"', ' ']).next() {
                if let Some(stem) = Path::new(bin).file_stem().and_then(|s| s.to_str()) {
                    keys.insert(stem.to_lowercase());
                    keys.insert(slugify(stem));
                }
            }
        }
    }
    keys
}

pub fn scan_stale_cache_in_dir(
    cache_dir: &Path,
    installed_apps: &[InstalledApp],
    cancel: Option<&Arc<AtomicBool>>,
) -> Vec<CleanTarget> {
    let mut results = Vec::new();
    if !cache_dir.is_dir() || runner::is_cancelled(cancel) {
        return results;
    }

    let protected: HashSet<&str> = PROTECTED_CACHE_DIRS.iter().copied().collect();
    let app_keys = collect_installed_cache_keys(installed_apps);

    let Ok(entries) = fs::read_dir(cache_dir) else {
        return results;
    };

    for entry in entries.flatten() {
        if runner::is_cancelled(cancel) {
            break;
        }
        let path = entry.path();
        if entry.file_type().map(|t| !t.is_dir() || t.is_symlink()).unwrap_or(true) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let norm = name.to_lowercase();
        let norm_slug = slugify(&name);
        if protected.contains(norm.as_str())
            || app_keys.contains(&norm)
            || app_keys.contains(&norm_slug)
        {
            continue;
        }
        let size = dir_size_limited(&path, cancel);
        if size >= MIN_STALE_CACHE_BYTES {
            results.push(CleanTarget {
                title: format!("~/.cache/{name}"),
                detail: "Unmatched user cache folder".to_string(),
                size_bytes: size,
                category: CleanCategory::StaleUserCache,
                path: Some(path),
                packages: Vec::new(),
            });
        }
    }

    results.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    results
}

fn parse_size_to_bytes(val: f64, unit: &str) -> u64 {
    let mult = match unit.trim() {
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "KiB" => 1024.0,
        "GB" => 1_000_000_000.0,
        "MB" => 1_000_000.0,
        "KB" => 1_000.0,
        _ => 1.0,
    };
    (val * mult) as u64
}

pub fn scan_system_cleanup(
    installed_apps: &[InstalledApp],
    cancel: Option<&Arc<AtomicBool>>,
) -> Vec<CleanTarget> {
    let distro = detect_distro();
    let mut targets = Vec::new();

    match distro.pm {
        PackageManagerKind::Pacman => {
            let pkg_cache_dir = Path::new("/var/cache/pacman/pkg");
            if pkg_cache_dir.is_dir() && !runner::is_cancelled(cancel) {
                let mut cache_bytes = 0u64;
                let mut count = 0usize;
                if let Ok(entries) = fs::read_dir(pkg_cache_dir) {
                    for entry in entries.flatten() {
                        if runner::is_cancelled(cancel) {
                            break;
                        }
                        if entry.file_name().to_string_lossy().contains(".pkg.tar") {
                            if let Ok(meta) = entry.metadata() {
                                if meta.is_file() {
                                    count += 1;
                                    cache_bytes = cache_bytes.saturating_add(meta.len());
                                }
                            }
                        }
                    }
                }
                if count > 0 && cache_bytes > 0 {
                    targets.push(CleanTarget {
                        title: format!("Pacman Package Cache ({count} archives)"),
                        detail: "/var/cache/pacman/pkg (keeps installed/recent versions)".to_string(),
                        size_bytes: cache_bytes,
                        category: CleanCategory::PackageCache,
                        path: Some(pkg_cache_dir.to_path_buf()),
                        packages: Vec::new(),
                    });
                }
            }

            if !runner::is_cancelled(cancel) {
                let mut cmd = Command::new("pacman");
                cmd.arg("-Qdtq");
                if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(10)) {
                    if out.status.success() {
                        let orphans: Vec<String> = String::from_utf8_lossy(&out.stdout)
                            .lines()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .map(str::to_string)
                            .collect();
                        if !orphans.is_empty() {
                            let mut total_bytes = 0u64;
                            let mut qi = Command::new("pacman");
                            qi.arg("-Qi").args(&orphans);
                            if let Ok(qo) = runner::run_output(&mut qi, cancel, Duration::from_secs(10)) {
                                for line in String::from_utf8_lossy(&qo.stdout).lines() {
                                    if let Some(rest) = line.strip_prefix("Installed Size") {
                                        if let Some(val_part) = rest.split(':').nth(1) {
                                            let p: Vec<&str> = val_part.split_whitespace().collect();
                                            if p.len() >= 2 {
                                                if let Ok(n) = p[0].parse::<f64>() {
                                                    total_bytes = total_bytes.saturating_add(parse_size_to_bytes(n, p[1]));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            let preview: Vec<&str> = orphans.iter().take(4).map(String::as_str).collect();
                            let extra = orphans.len().saturating_sub(preview.len());
                            let detail = if extra > 0 {
                                format!("{} (+{} more orphans)", preview.join(", "), extra)
                            } else {
                                preview.join(", ")
                            };
                            targets.push(CleanTarget {
                                title: format!("Orphaned Dependencies ({} packages)", orphans.len()),
                                detail,
                                size_bytes: total_bytes,
                                category: CleanCategory::OrphanPackages,
                                path: None,
                                packages: orphans,
                            });
                        }
                    }
                }
            }
        }
        PackageManagerKind::Apt => {
            let apt_cache = Path::new("/var/cache/apt/archives");
            if apt_cache.is_dir() && !runner::is_cancelled(cancel) {
                let sz = dir_size_limited(apt_cache, cancel);
                if sz > MIN_STALE_CACHE_BYTES {
                    targets.push(CleanTarget {
                        title: "APT Downloaded Archives".to_string(),
                        detail: "/var/cache/apt/archives (apt-get clean)".to_string(),
                        size_bytes: sz,
                        category: CleanCategory::PackageCache,
                        path: Some(apt_cache.to_path_buf()),
                        packages: Vec::new(),
                    });
                }
            }
            if !runner::is_cancelled(cancel) {
                let mut cmd = Command::new("apt-get");
                cmd.args(["-s", "autoremove"]);
                if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(10)) {
                    let rem_count = String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .filter(|l| l.starts_with("Remv "))
                        .count();
                    if rem_count > 0 {
                        targets.push(CleanTarget {
                            title: format!("Unused APT Dependencies ({rem_count} packages)"),
                            detail: "apt-get autoremove -y".to_string(),
                            size_bytes: 0,
                            category: CleanCategory::OrphanPackages,
                            path: None,
                            packages: vec!["autoremove".to_string()],
                        });
                    }
                }
            }
        }
        PackageManagerKind::Dnf => {
            for dir in ["/var/cache/dnf", "/var/cache/libdnf5"] {
                let p = Path::new(dir);
                if p.is_dir() && !runner::is_cancelled(cancel) {
                    let sz = dir_size_limited(p, cancel);
                    if sz > MIN_STALE_CACHE_BYTES {
                        targets.push(CleanTarget {
                            title: "DNF Package Cache".to_string(),
                            detail: format!("{dir} (dnf clean packages)"),
                            size_bytes: sz,
                            category: CleanCategory::PackageCache,
                            path: Some(p.to_path_buf()),
                            packages: Vec::new(),
                        });
                        break;
                    }
                }
            }
        }
        PackageManagerKind::Zypper | PackageManagerKind::Universal => {}
    }

    // Cross-distro: unused Flatpak runtimes
    if distro.has_flatpak && !runner::is_cancelled(cancel) {
        let mut cmd = Command::new("flatpak");
        cmd.args(["uninstall", "--unused", "--assumeno"]);
        if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(12)) {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let unused_lines = stdout
                .lines()
                .filter(|l| l.contains("runtime/") || l.trim().starts_with("org.") || l.trim().starts_with("com."))
                .count();
            if unused_lines > 0 || stdout.to_lowercase().contains("nothing unused") == false && stdout.contains("1.") {
                targets.push(CleanTarget {
                    title: "Unused Flatpak Runtimes".to_string(),
                    detail: "flatpak uninstall --unused -y".to_string(),
                    size_bytes: 0,
                    category: CleanCategory::UnusedFlatpaks,
                    path: None,
                    packages: Vec::new(),
                });
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        targets.extend(scan_stale_cache_in_dir(
            &home.join(".cache"),
            installed_apps,
            cancel,
        ));
    }

    targets
}

pub fn execute_cleanup(
    targets: &[CleanTarget],
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: impl FnMut(ProgressSnapshot),
) -> Result<u64, String> {
    let distro = detect_distro();
    let mut reclaimed = 0u64;
    let user_cache = dirs::home_dir().map(|h| h.join(".cache"));

    for target in targets {
        if runner::is_cancelled(cancel) {
            return Err("Cleanup cancelled".to_string());
        }

        match target.category {
            CleanCategory::PackageCache => {
                let mut cmd = Command::new("pkexec");
                match distro.pm {
                    PackageManagerKind::Pacman => {
                        if distro.has_paccache {
                            cmd.args(["paccache", "-r"]);
                        } else {
                            cmd.args(["pacman", "-Sc", "--noconfirm"]);
                        }
                    }
                    PackageManagerKind::Apt => {
                        cmd.args(["apt-get", "clean"]);
                    }
                    PackageManagerKind::Dnf => {
                        cmd.args(["dnf", "clean", "packages"]);
                    }
                    PackageManagerKind::Zypper => {
                        cmd.args(["zypper", "--non-interactive", "clean"]);
                    }
                    PackageManagerKind::Universal => continue,
                }
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(300)), &mut |line| {
                    on_progress(ProgressSnapshot {
                        label: target.title.clone(),
                        detail: line.to_string(),
                        fraction: None,
                    });
                })?;
                reclaimed = reclaimed.saturating_add(target.size_bytes);
            }
            CleanCategory::OrphanPackages => {
                let mut cmd = Command::new("pkexec");
                match distro.pm {
                    PackageManagerKind::Pacman => {
                        if target.packages.is_empty() {
                            continue;
                        }
                        cmd.args(["pacman", "-Rns", "--noconfirm"]).args(&target.packages);
                    }
                    PackageManagerKind::Apt => {
                        cmd.args(["apt-get", "autoremove", "-y"]);
                    }
                    PackageManagerKind::Dnf => {
                        cmd.args(["dnf", "autoremove", "-y"]);
                    }
                    _ => continue,
                }
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(300)), &mut |line| {
                    on_progress(ProgressSnapshot {
                        label: "Removing orphaned packages".to_string(),
                        detail: line.to_string(),
                        fraction: None,
                    });
                })?;
                reclaimed = reclaimed.saturating_add(target.size_bytes);
            }
            CleanCategory::UnusedFlatpaks => {
                let mut cmd = Command::new("flatpak");
                cmd.args(["uninstall", "--unused", "-y"]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(300)), &mut |line| {
                    on_progress(ProgressSnapshot {
                        label: "Removing unused Flatpak runtimes".to_string(),
                        detail: line.to_string(),
                        fraction: None,
                    });
                })?;
            }
            CleanCategory::StaleUserCache => {
                if let (Some(path), Some(root)) = (&target.path, &user_cache) {
                    if path.starts_with(root)
                        && path != root
                        && path
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
                    {
                        on_progress(ProgressSnapshot {
                            label: "Removing stale user cache".to_string(),
                            detail: target.title.clone(),
                            fraction: None,
                        });
                        fs::remove_dir_all(path)
                            .map_err(|e| format!("Failed to remove {}: {e}", path.display()))?;
                        reclaimed = reclaimed.saturating_add(target.size_bytes);
                    }
                }
            }
        }
    }

    Ok(reclaimed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AppSource;

    #[test]
    fn stale_cache_scan_skips_protected_and_installed_dirs() {
        let root = std::env::temp_dir().join("installxs_test_cache_sweeper");
        let _ = fs::remove_dir_all(&root);
        let fontconfig = root.join("fontconfig");
        let active_app = root.join("mycoolapp");
        let stale_app = root.join("oldremovedapp");
        fs::create_dir_all(&fontconfig).unwrap();
        fs::create_dir_all(&active_app).unwrap();
        fs::create_dir_all(&stale_app).unwrap();

        let big_blob = vec![0u8; 6 * 1024 * 1024];
        fs::write(fontconfig.join("cache.bin"), &big_blob).unwrap();
        fs::write(active_app.join("cache.bin"), &big_blob).unwrap();
        fs::write(stale_app.join("cache.bin"), &big_blob).unwrap();

        let installed = vec![InstalledApp {
            id: "arch:mycoolapp".into(),
            name: "MyCoolApp".into(),
            version: None,
            comment: None,
            source: AppSource::Pacman,
            exec: Some("mycoolapp".into()),
            icon: None,
            desktop_file: None,
            package_name: Some("mycoolapp".into()),
            install_date: None,
            installed_size: None,
            is_managed_by_installxs: false,
            install_path: None,
            installed_files: vec![],
        }];

        let hits = scan_stale_cache_in_dir(&root, &installed, None);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "~/.cache/oldremovedapp");
    }
}
