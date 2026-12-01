use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use walkdir::WalkDir;
use crate::db;
use crate::installer::slugify;
use crate::models::{AppResiduals, AppSource, InstalledApp, ResidualTarget};
use crate::runner;

const MAX_WALK_ENTRIES: usize = 150_000;

fn resolve_arch_package_name(app: &InstalledApp) -> String {
    if let Some(ref pkg) = app.package_name {
        if !pkg.is_empty() {
            return pkg.clone();
        }
    }
    if let Some(ref desk) = app.desktop_file {
        let mut cmd = Command::new("pacman");
        cmd.args(["-Qoq", &desk.to_string_lossy()]);
        if let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(5)) {
            if out.status.success() {
                if let Some(owner) = String::from_utf8_lossy(&out.stdout).lines().next() {
                    let trimmed = owner.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
    }
    app.id
        .strip_prefix("arch:")
        .or_else(|| app.id.strip_prefix("sys:"))
        .unwrap_or(&app.id)
        .to_string()
}

fn resolve_deb_or_rpm_package_name(app: &InstalledApp, is_deb: bool) -> String {
    if let Some(ref pkg) = app.package_name {
        return pkg.clone();
    }
    if let Some(ref desktop) = app.desktop_file {
        let mut cmd = if is_deb {
            let mut c = Command::new("dpkg-query");
            c.args(["-S"]).arg(desktop);
            c
        } else {
            let mut c = Command::new("rpm");
            c.args(["-qf", "--qf", "%{NAME}\n"]).arg(desktop);
            c
        };
        if let Ok(out) = runner::run_output(&mut cmd, None, Duration::from_secs(5)) {
            if out.status.success() {
                if let Some(line) = String::from_utf8_lossy(&out.stdout).lines().next() {
                    let pkg = if is_deb {
                        line.split(':').next().unwrap_or("")
                    } else {
                        line
                    }
                    .trim();
                    if !pkg.is_empty() && !pkg.contains("not owned") {
                        return pkg.to_string();
                    }
                }
            }
        }
    }
    app.id.strip_prefix("sys:").unwrap_or(&app.id).to_string()
}

pub fn uninstall_with_residuals_cancellable(
    app: &InstalledApp,
    selected_residuals: &[PathBuf],
    cancel: Option<&Arc<AtomicBool>>,
    on_step: &mut dyn FnMut(&str),
) -> Result<u64, String> {
    let mut freed_bytes = 0;

    on_step(&format!("Removing {}...", app.name));
    if app.is_managed_by_installxs {
        uninstall_installxs_app(app)?;
    } else {
        match app.source {
            AppSource::Flatpak => {
                let id = app
                    .package_name
                    .as_deref()
                    .unwrap_or_else(|| app.id.strip_prefix("flatpak:").unwrap_or(&app.id));
                let mut cmd = Command::new("flatpak");
                cmd.args(["uninstall", "-y", id]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})
                    .map_err(|e| format!("flatpak uninstall failed: {e}"))?;
            }
            AppSource::Pacman | AppSource::Aur => {
                let pkg_name = resolve_arch_package_name(app);
                let mut cmd = Command::new("pkexec");
                cmd.args(["pacman", "-R", "--noconfirm", &pkg_name]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})
                    .map_err(|e| format!("pacman -R '{pkg_name}' failed: {e}"))?;
            }
            AppSource::Apt => {
                let pkg_name = resolve_deb_or_rpm_package_name(app, true);
                let mut cmd = Command::new("pkexec");
                cmd.args(["apt-get", "remove", "-y", &pkg_name]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})
                    .map_err(|e| format!("apt-get remove '{pkg_name}' failed: {e}"))?;
            }
            AppSource::Dnf => {
                let pkg_name = resolve_deb_or_rpm_package_name(app, false);
                let mut cmd = Command::new("pkexec");
                cmd.args(["dnf", "remove", "-y", &pkg_name]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})
                    .map_err(|e| format!("dnf remove '{pkg_name}' failed: {e}"))?;
            }
            AppSource::Zypper => {
                let pkg_name = resolve_deb_or_rpm_package_name(app, false);
                let mut cmd = Command::new("pkexec");
                cmd.args(["zypper", "--non-interactive", "remove", &pkg_name]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})
                    .map_err(|e| format!("zypper remove '{pkg_name}' failed: {e}"))?;
            }
            AppSource::Snap => {
                let pkg_name = app
                    .package_name
                    .as_deref()
                    .unwrap_or(&app.name);
                let mut cmd = Command::new("pkexec");
                cmd.args(["snap", "remove", pkg_name]);
                runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})
                    .map_err(|e| format!("snap remove '{pkg_name}' failed: {e}"))?;
            }
            AppSource::Manual | AppSource::AppImage => {
                if let Some(ref desktop) = app.desktop_file {
                    if desktop.starts_with(db::user_applications_dir()) {
                        let _ = fs::remove_file(desktop);
                        let mut db_cmd = Command::new("update-desktop-database");
                        db_cmd.arg(db::user_applications_dir());
                        let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));
                    }
                }
            }
            _ => return Err("Uninstall not supported for this source".to_string()),
        }
    }

    if !selected_residuals.is_empty() {
        on_step("Purging selected cache and config folders...");
        freed_bytes += purge_residuals(selected_residuals, cancel)?;
    }

    Ok(freed_bytes)
}

pub fn calculate_path_size_cancellable(path: &Path, cancel: Option<&Arc<AtomicBool>>) -> u64 {
    if !path.exists() {
        return 0;
    }
    if path.is_file() || path.is_symlink() {
        return path.metadata().map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0u64;
    for (idx, entry) in WalkDir::new(path).into_iter().flatten().enumerate() {
        if idx >= MAX_WALK_ENTRIES || runner::is_cancelled(cancel) {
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

fn collect_candidate_slugs(app: &InstalledApp) -> HashSet<String> {
    let mut candidate_slugs = HashSet::new();
    candidate_slugs.insert(slugify(&app.name));
    candidate_slugs.insert(app.name.to_lowercase());
    candidate_slugs.insert(app.name.to_lowercase().replace(' ', ""));
    candidate_slugs.insert(app.name.to_lowercase().replace(' ', "-"));

    if let Some(ref pkg) = app.package_name {
        candidate_slugs.insert(pkg.to_lowercase());
    }
    if let Some(ref exec) = app.exec {
        if let Some(first_word) = exec.trim_start_matches('"').split(['"', ' ']).next() {
            let p = Path::new(first_word);
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                candidate_slugs.insert(slugify(stem));
                candidate_slugs.insert(stem.to_lowercase());
            }
        }
    }
    candidate_slugs
}

fn is_safe_residual_slug(slug: &str) -> bool {
    slug.len() >= 2 && !matches!(slug, "bin" | "share" | "local" | "config" | "cache")
}

pub fn detect_residuals_cancellable(app: &InstalledApp, cancel: Option<&Arc<AtomicBool>>) -> AppResiduals {
    let Some(home) = dirs::home_dir() else {
        return AppResiduals::default();
    };
    detect_residuals_in_home(app, &home, cancel)
}

fn detect_residuals_in_home(
    app: &InstalledApp,
    home: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> AppResiduals {
    let mut targets = Vec::new();
    let candidate_slugs = collect_candidate_slugs(app);

    let flatpak_id = if app.source == AppSource::Flatpak {
        Some(
            app.package_name
                .clone()
                .unwrap_or_else(|| app.id.strip_prefix("flatpak:").unwrap_or(&app.id).to_string()),
        )
    } else {
        None
    };

    let search_roots = [
        (home.join(".config"), "Configuration", false, true),
        (home.join(".cache"), "App Cache & Temp", true, false),
        (home.join(".local/share"), "Local Application Data", false, false),
        (home.join(".local/state"), "Application State Logs", false, false),
    ];

    let mut seen_paths = HashSet::new();

    for (root, label_type, is_cache, is_config) in &search_roots {
        if !root.is_dir() || runner::is_cancelled(cancel) {
            continue;
        }
        for slug in &candidate_slugs {
            if !is_safe_residual_slug(slug) {
                continue;
            }
            let target_path = root.join(slug);
            if target_path.exists() && seen_paths.insert(target_path.clone()) {
                let size = calculate_path_size_cancellable(&target_path, cancel);
                if size > 0 {
                    targets.push(ResidualTarget {
                        path: target_path.clone(),
                        label: format!(
                            "{} (~/{})",
                            label_type,
                            target_path.strip_prefix(home).unwrap_or(&target_path).display()
                        ),
                        size_bytes: size,
                        is_cache: *is_cache,
                        is_config: *is_config,
                        selected: true,
                    });
                }
            }
        }
    }

    if let Some(ref fid) = flatpak_id {
        let var_app = home.join(".var/app").join(fid);
        if var_app.exists() && seen_paths.insert(var_app.clone()) && !runner::is_cancelled(cancel) {
            let size = calculate_path_size_cancellable(&var_app, cancel);
            targets.push(ResidualTarget {
                path: var_app,
                label: format!("Flatpak Sandbox Data (~/.var/app/{fid})"),
                size_bytes: size,
                is_cache: true,
                is_config: true,
                selected: true,
            });
        }
    }

    let total_bytes = targets.iter().map(|t| t.size_bytes).sum();
    AppResiduals { targets, total_bytes }
}

pub fn purge_residuals(paths: &[PathBuf], cancel: Option<&Arc<AtomicBool>>) -> Result<u64, String> {
    let mut total_freed = 0;
    for path in paths {
        if runner::is_cancelled(cancel) {
            return Err("Cancelled".to_string());
        }
        if path.exists() {
            let size = calculate_path_size_cancellable(path, cancel);
            if path.is_file() || path.is_symlink() {
                let _ = fs::remove_file(path);
            } else if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            }
            total_freed += size;
        }
    }
    Ok(total_freed)
}

fn uninstall_installxs_app(app: &InstalledApp) -> Result<(), String> {
    for file in &app.installed_files {
        if file.is_file() || file.is_symlink() {
            let _ = fs::remove_file(file);
        } else if file.is_dir() {
            let _ = fs::remove_dir_all(file);
        }
    }

    if let Some(ref dir) = app.install_path {
        if dir.exists() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    if let Some(ref desktop) = app.desktop_file {
        if desktop.exists() {
            let _ = fs::remove_file(desktop);
        }
    }

    let _ = db::remove_app(&app.id);

    let mut db_cmd = Command::new("update-desktop-database");
    db_cmd.arg(db::user_applications_dir());
    let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_reserved_short_slugs_in_residual_scan() {
        assert!(!is_safe_residual_slug("a"));
        assert!(!is_safe_residual_slug("bin"));
        assert!(!is_safe_residual_slug("config"));
        assert!(is_safe_residual_slug("helium"));
    }

    #[test]
    fn detects_only_matching_residuals_in_temp_home() {
        let root = std::env::temp_dir().join("installxs_test_home_residuals");
        let _ = fs::remove_dir_all(&root);
        let cfg = root.join(".config/testapp");
        let unrelated = root.join(".config/bin");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(cfg.join("prefs.json"), b"{}").unwrap();
        fs::write(unrelated.join("keep"), b"keep").unwrap();

        let app = InstalledApp {
            id: "arch:testapp".into(),
            name: "TestApp".into(),
            version: None,
            comment: None,
            source: AppSource::Pacman,
            exec: Some("testapp".into()),
            icon: None,
            desktop_file: None,
            package_name: Some("testapp".into()),
            install_date: None,
            installed_size: None,
            is_managed_by_installxs: false,
            install_path: None,
            installed_files: vec![],
        };

        let res = detect_residuals_in_home(&app, &root, None);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(res.targets.len(), 1);
        assert_eq!(res.targets[0].size_bytes, 2);
    }
}
