pub mod desktop_parser;
pub mod icon_resolver;
pub mod updates;
pub mod store;
pub mod backup;
pub mod cleaner;
pub mod permissions;
pub mod release_updater;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::db;
use crate::distro::{detect_distro, PackageManagerKind};
use crate::models::{AppSource, InstalledApp};
use crate::runner;
use desktop_parser::parse_desktop_file;
use icon_resolver::resolve_app_icon;

pub fn scan_all_apps() -> Vec<InstalledApp> {
    let distro = detect_distro();
    let mut apps = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    let (sys_meta, explicit_pkgs, aur_pkgs, desktop_pkg_map, flatpak_apps, snap_apps) =
        thread::scope(|s| {
            let h_sys = s.spawn(|| load_system_metadata(distro.pm));
            let h_exp = s.spawn(|| {
                if distro.pm == PackageManagerKind::Pacman {
                    run_pacman_pkg_list("-Qqe")
                } else {
                    HashSet::new()
                }
            });
            let h_aur = s.spawn(|| {
                if distro.pm == PackageManagerKind::Pacman {
                    run_pacman_pkg_list("-Qqm")
                } else {
                    HashSet::new()
                }
            });
            let h_desk_map = s.spawn(|| load_desktop_package_map(distro.pm));
            let h_flat = s.spawn(|| {
                if distro.has_flatpak {
                    query_flatpak_apps()
                } else {
                    Vec::new()
                }
            });
            let h_snap = s.spawn(|| {
                if distro.has_snap {
                    query_snap_apps()
                } else {
                    Vec::new()
                }
            });
            (
                h_sys.join().unwrap_or_default(),
                h_exp.join().unwrap_or_default(),
                h_aur.join().unwrap_or_default(),
                h_desk_map.join().unwrap_or_default(),
                h_flat.join().unwrap_or_default(),
                h_snap.join().unwrap_or_default(),
            )
        });

    // 1. InstallXS Managed Apps
    let managed_db = db::load_database();
    for mut app in managed_db.apps {
        seen_keys.insert(app.name.trim().to_lowercase());
        seen_keys.insert(app.id.clone());
        if let Some(ref desk) = app.desktop_file {
            if let Some(stem) = desk.file_stem().and_then(|s| s.to_str()) {
                seen_keys.insert(stem.to_string());
            }
        }
        if let Some(ref icon_name) = app.icon {
            if let Some(resolved) = resolve_app_icon(icon_name) {
                app.icon = Some(resolved.to_string_lossy().to_string());
            }
        }
        apps.push(app);
    }

    // 2. Flatpak Apps
    for mut fp in flatpak_apps {
        let norm_name = fp.name.trim().to_lowercase();
        let app_id = fp.package_name.clone().unwrap_or_default();
        if seen_keys.contains(&norm_name) || seen_keys.contains(&app_id) {
            continue;
        }
        seen_keys.insert(norm_name);
        if !app_id.is_empty() {
            seen_keys.insert(app_id.clone());
            fp.icon = resolve_app_icon(&app_id).map(|p| p.to_string_lossy().to_string());
        }
        apps.push(fp);
    }

    // 3. Snap Apps
    for sp in snap_apps {
        let norm_name = sp.name.trim().to_lowercase();
        let pkg = sp.package_name.clone().unwrap_or_default();
        if seen_keys.contains(&norm_name) || (!pkg.is_empty() && seen_keys.contains(&pkg)) {
            continue;
        }
        seen_keys.insert(norm_name);
        if !pkg.is_empty() {
            seen_keys.insert(pkg);
        }
        apps.push(sp);
    }

    // 4. User Local Applications (~/.local/share/applications)
    scan_user_local_desktop_apps(&mut apps, &mut seen_keys);

    // 5. System Packages (Pacman/AUR, APT, DNF, or Zypper)
    scan_system_packages(
        &mut apps,
        &mut seen_keys,
        distro.pm,
        &sys_meta,
        &explicit_pkgs,
        &aur_pkgs,
        &desktop_pkg_map,
    );

    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

fn query_flatpak_apps() -> Vec<InstalledApp> {
    let mut cmd = Command::new("flatpak");
    cmd.args(["list", "--app", "--columns=application,name,version,origin"]);
    let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(10)) else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }

    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            let app_id = parts.first()?.trim();
            if app_id.is_empty() {
                return None;
            }
            let name = parts.get(1).map(|s| s.trim()).unwrap_or(app_id);
            let version = parts
                .get(2)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from);
            Some(InstalledApp {
                id: format!("flatpak:{app_id}"),
                name: name.to_string(),
                version,
                comment: Some("Flatpak Application".to_string()),
                source: AppSource::Flatpak,
                exec: Some(format!("flatpak run {app_id}")),
                icon: None,
                desktop_file: None,
                package_name: Some(app_id.to_string()),
                install_date: None,
                installed_size: None,
                is_managed_by_installxs: false,
                install_path: None,
                installed_files: Vec::new(),
            })
        })
        .collect()
}

fn query_snap_apps() -> Vec<InstalledApp> {
    let desktop_dir = Path::new("/var/lib/snapd/desktop/applications");
    if !desktop_dir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(desktop_dir) else {
        return Vec::new();
    };

    let mut snaps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Some(desktop) = parse_desktop_file(&path) else {
            continue;
        };
        if desktop.no_display {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let pkg_name = stem
            .split('_')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(stem)
            .to_string();
        let resolved_icon = desktop
            .icon
            .as_deref()
            .and_then(resolve_app_icon)
            .map(|p| p.to_string_lossy().to_string());
        snaps.push(InstalledApp {
            id: format!("snap:{stem}"),
            name: desktop.name,
            version: desktop.version,
            comment: desktop.comment,
            source: AppSource::Snap,
            exec: desktop.exec,
            icon: resolved_icon,
            desktop_file: Some(path),
            package_name: Some(pkg_name),
            install_date: None,
            installed_size: None,
            is_managed_by_installxs: false,
            install_path: None,
            installed_files: Vec::new(),
        });
    }
    snaps
}

fn extract_exec_binary(exec: &str) -> Option<PathBuf> {
    let trimmed = exec.trim();
    let token = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        trimmed.split_whitespace().next()?
    };
    let path = PathBuf::from(token);
    if path.is_file() { Some(path) } else { None }
}

fn scan_user_local_desktop_apps(apps: &mut Vec<InstalledApp>, seen_keys: &mut HashSet<String>) {
    let dir = db::user_applications_dir();
    if !dir.exists() {
        return;
    }

    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
                let file_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                if file_stem.is_empty() || seen_keys.contains(file_stem) {
                    continue;
                }

                if let Some(entry) = parse_desktop_file(&path) {
                    if entry.no_display {
                        continue;
                    }

                    let norm_name = entry.name.trim().to_lowercase();
                    if seen_keys.contains(&norm_name) {
                        continue;
                    }

                    seen_keys.insert(norm_name);
                    seen_keys.insert(file_stem.to_string());

                    let is_appimage = entry
                        .exec
                        .as_ref()
                        .map(|e| e.to_lowercase().contains("appimage"))
                        .unwrap_or(false);
                    let resolved_icon = entry
                        .icon
                        .as_deref()
                        .and_then(resolve_app_icon)
                        .map(|p| p.to_string_lossy().to_string());
                    let bin_path = entry.exec.as_deref().and_then(extract_exec_binary);
                    let installed_size = bin_path
                        .as_ref()
                        .and_then(|p| fs::metadata(p).ok())
                        .map(|m| m.len());

                    apps.push(InstalledApp {
                        id: format!("local:{file_stem}"),
                        name: entry.name,
                        version: entry.version,
                        comment: entry.comment,
                        source: if is_appimage {
                            AppSource::AppImage
                        } else {
                            AppSource::Manual
                        },
                        exec: entry.exec,
                        icon: resolved_icon,
                        desktop_file: Some(path),
                        package_name: None,
                        install_date: None,
                        installed_size,
                        is_managed_by_installxs: false,
                        install_path: bin_path.and_then(|p| p.parent().map(Path::to_path_buf)),
                        installed_files: Vec::new(),
                    });
                }
            }
        }
    }
}

fn run_pacman_pkg_list(flag: &str) -> HashSet<String> {
    let mut cmd = Command::new("pacman");
    cmd.arg(flag);
    runner::run_output(&mut cmd, None, Duration::from_secs(10))
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(|l| l.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn scan_system_packages(
    apps: &mut Vec<InstalledApp>,
    seen_keys: &mut HashSet<String>,
    pm: PackageManagerKind,
    sys_meta: &HashMap<String, (String, u64)>,
    explicit_pkgs: &HashSet<String>,
    aur_pkgs: &HashSet<String>,
    desktop_pkg_map: &HashMap<String, String>,
) {
    let app_dir = Path::new("/usr/share/applications");
    if !app_dir.exists() {
        return;
    }
    let Ok(entries) = fs::read_dir(app_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let file_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if file_stem.is_empty() || seen_keys.contains(file_stem) {
            continue;
        }
        let Some(desktop) = parse_desktop_file(&path) else {
            continue;
        };
        if desktop.no_display {
            continue;
        }
        let norm_name = desktop.name.trim().to_lowercase();
        if seen_keys.contains(&norm_name) {
            continue;
        }

        let path_str = path.to_string_lossy().to_string();
        let mut matched_pkg = desktop_pkg_map
            .get(&path_str)
            .cloned()
            .unwrap_or_else(|| file_stem.to_string());
        let mut has_exact_pkg = desktop_pkg_map.contains_key(&path_str)
            || explicit_pkgs.contains(&matched_pkg)
            || aur_pkgs.contains(&matched_pkg)
            || sys_meta.contains_key(&matched_pkg);

        if !has_exact_pkg {
            if let Some(ref exec) = desktop.exec {
                let first = exec
                    .trim_start_matches('"')
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                let binary_name = Path::new(first)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .trim_end_matches('"');
                if explicit_pkgs.contains(binary_name)
                    || aur_pkgs.contains(binary_name)
                    || sys_meta.contains_key(binary_name)
                {
                    matched_pkg = binary_name.to_string();
                    has_exact_pkg = true;
                }
            }
        }

        let is_aur = pm == PackageManagerKind::Pacman && aur_pkgs.contains(&matched_pkg);
        let source = if is_aur {
            AppSource::Aur
        } else {
            pm.system_source()
        };

        let (version, installed_size) = sys_meta
            .get(&matched_pkg)
            .or_else(|| sys_meta.get(file_stem))
            .map(|(v, s)| (Some(v.clone()), Some(*s)))
            .unwrap_or((None, None));

        seen_keys.insert(norm_name);
        seen_keys.insert(file_stem.to_string());

        let resolved_icon = desktop
            .icon
            .as_deref()
            .and_then(resolve_app_icon)
            .map(|p| p.to_string_lossy().to_string());

        apps.push(InstalledApp {
            id: format!("sys:{file_stem}"),
            name: desktop.name,
            version,
            comment: desktop.comment,
            source,
            exec: desktop.exec,
            icon: resolved_icon,
            desktop_file: Some(path),
            package_name: if has_exact_pkg { Some(matched_pkg) } else { None },
            install_date: None,
            installed_size,
            is_managed_by_installxs: false,
            install_path: None,
            installed_files: Vec::new(),
        });
    }
}

fn load_desktop_package_map(pm: PackageManagerKind) -> HashMap<String, String> {
    let mut map = HashMap::new();
    match pm {
        PackageManagerKind::Apt => {
            let mut cmd = Command::new("dpkg-query");
            cmd.args(["-S", "/usr/share/applications/*.desktop"]);
            if let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(8)) {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    if let Some((pkg_part, path_part)) = line.split_once(": ") {
                        let pkg = pkg_part.split(',').next().unwrap_or(pkg_part).trim();
                        if !pkg.is_empty() {
                            map.insert(path_part.trim().to_string(), pkg.to_string());
                        }
                    }
                }
            }
        }
        PackageManagerKind::Dnf | PackageManagerKind::Zypper => {
            let Ok(entries) = fs::read_dir("/usr/share/applications") else {
                return map;
            };
            let paths: Vec<String> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("desktop"))
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            if paths.is_empty() {
                return map;
            }
            for chunk in paths.chunks(80) {
                let mut cmd = Command::new("rpm");
                cmd.args(["-qf", "--qf", "%{NAME}\n"]).args(chunk);
                if let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(10)) {
                    for (path, line) in chunk.iter().zip(String::from_utf8_lossy(&out.stdout).lines()) {
                        let pkg = line.trim();
                        if !pkg.is_empty() && !pkg.contains("not owned") {
                            map.insert(path.clone(), pkg.to_string());
                        }
                    }
                }
            }
        }
        PackageManagerKind::Pacman | PackageManagerKind::Universal => {}
    }
    map
}

fn load_system_metadata(pm: PackageManagerKind) -> HashMap<String, (String, u64)> {
    match pm {
        PackageManagerKind::Pacman => load_pacman_metadata(),
        PackageManagerKind::Apt => load_dpkg_metadata(),
        PackageManagerKind::Dnf | PackageManagerKind::Zypper => load_rpm_metadata(),
        PackageManagerKind::Universal => HashMap::new(),
    }
}

fn load_dpkg_metadata() -> HashMap<String, (String, u64)> {
    let mut map = HashMap::new();
    let mut cmd = Command::new("dpkg-query");
    cmd.args(["-W", "-f=${Package}\t${Version}\t${Installed-Size}\n"]);
    if let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(12)) {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() >= 3 {
                    let size_kib = parts[2].trim().parse::<u64>().unwrap_or(0);
                    map.insert(
                        parts[0].trim().to_string(),
                        (parts[1].trim().to_string(), size_kib * 1024),
                    );
                }
            }
        }
    }
    map
}

fn load_rpm_metadata() -> HashMap<String, (String, u64)> {
    let mut map = HashMap::new();
    let mut cmd = Command::new("rpm");
    cmd.args(["-qa", "--qf", "%{NAME}\t%{VERSION}-%{RELEASE}\t%{SIZE}\n"]);
    if let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(12)) {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() >= 3 {
                    let bytes = parts[2].trim().parse::<u64>().unwrap_or(0);
                    map.insert(
                        parts[0].trim().to_string(),
                        (parts[1].trim().to_string(), bytes),
                    );
                }
            }
        }
    }
    map
}

fn load_pacman_metadata() -> HashMap<String, (String, u64)> {
    let mut map = HashMap::new();
    let mut cmd = Command::new("pacman");
    cmd.arg("-Qi");
    if let Ok(output) = runner::run_output(&mut cmd, None, Duration::from_secs(15)) {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut current_name = String::new();
            let mut current_version = String::new();

            for line in stdout.lines() {
                if let Some(rest) = line.strip_prefix("Name            : ") {
                    current_name = rest.trim().to_string();
                    current_version.clear();
                } else if let Some(rest) = line.strip_prefix("Version         : ") {
                    current_version = rest.trim().to_string();
                } else if let Some(rest) = line.strip_prefix("Installed Size  : ") {
                    let size = parse_pacman_size(rest.trim());
                    if !current_name.is_empty() {
                        map.insert(current_name.clone(), (current_version.clone(), size));
                    }
                }
            }
        }
    }
    map
}

fn parse_pacman_size(s: &str) -> u64 {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() < 2 {
        return 0;
    }
    let num: f64 = parts[0].parse().unwrap_or(0.0);
    match parts[1].to_lowercase().as_str() {
        "b" | "bytes" => num as u64,
        "kib" | "kb" => (num * 1024.0) as u64,
        "mib" | "mb" => (num * 1024.0 * 1024.0) as u64,
        "gib" | "gb" => (num * 1024.0 * 1024.0 * 1024.0) as u64,
        _ => num as u64,
    }
}
