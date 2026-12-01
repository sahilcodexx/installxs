use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::db;
use crate::distro::{detect_distro, PackageManagerKind};
use crate::models::{AppSource, AvailableUpdate};
use crate::runner::{self, ProgressSnapshot};

fn make_update(
    package_name: String,
    current_version: String,
    new_version: String,
    source: AppSource,
    repository: &str,
    target_app_id: Option<String>,
) -> AvailableUpdate {
    AvailableUpdate {
        package_name,
        current_version,
        new_version,
        source,
        repository: Some(repository.to_string()),
        download_size: None,
        download_url: None,
        target_app_id,
        release_notes: None,
        checksum_url: None,
    }
}

fn parse_arrow_updates(stdout: &str, source: AppSource, repo: &str) -> Vec<AvailableUpdate> {
    stdout
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 && parts[2] == "->" {
                Some(make_update(
                    parts[0].to_string(),
                    parts[1].to_string(),
                    parts[3].to_string(),
                    source.clone(),
                    repo,
                    None,
                ))
            } else {
                None
            }
        })
        .collect()
}

pub fn parse_apt_upgradable(stdout: &str) -> Vec<AvailableUpdate> {
    stdout
        .lines()
        .filter_map(|line| {
            // Format: pkg/noble-updates 1.2.3 amd64 [upgradable from: 1.2.2]
            let (pkg, rest) = line.split_once('/')?;
            let after_pkg = rest.split_whitespace().collect::<Vec<_>>();
            if after_pkg.len() < 4 || !line.contains("[upgradable from:") {
                return None;
            }
            let new_ver = after_pkg[1].to_string();
            let cur_ver = line
                .split("[upgradable from:")
                .nth(1)
                .map(|s| s.trim().trim_end_matches(']').to_string())
                .unwrap_or_else(|| "installed".to_string());
            Some(make_update(
                pkg.trim().to_string(),
                cur_ver,
                new_ver,
                AppSource::Apt,
                "APT",
                None,
            ))
        })
        .collect()
}

pub fn parse_dnf_updates(stdout: &str) -> Vec<AvailableUpdate> {
    stdout
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("Last metadata") || trimmed.starts_with("Obsoleting") {
                return None;
            }
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 3 {
                let pkg = parts[0].split('.').next().unwrap_or(parts[0]).to_string();
                return Some(make_update(
                    pkg,
                    "installed".to_string(),
                    parts[1].to_string(),
                    AppSource::Dnf,
                    parts[2],
                    None,
                ));
            }
            None
        })
        .collect()
}

pub fn parse_zypper_updates(stdout: &str) -> Vec<AvailableUpdate> {
    stdout
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('|').map(str::trim).collect();
            if cols.len() >= 6 && (cols[0] == "v" || cols[0] == "i") && !cols[2].eq_ignore_ascii_case("name") {
                Some(make_update(
                    cols[2].to_string(),
                    cols[3].to_string(),
                    cols[4].to_string(),
                    AppSource::Zypper,
                    cols[1],
                    None,
                ))
            } else {
                None
            }
        })
        .collect()
}

pub fn check_system_updates() -> Vec<AvailableUpdate> {
    check_system_updates_with_progress(None, |_| {})
}

pub fn check_system_updates_with_progress(
    cancel: Option<&Arc<AtomicBool>>,
    on_step: impl Fn(&str) + Sync,
) -> Vec<AvailableUpdate> {
    let distro = detect_distro();
    let prefs = db::load_ui_prefs();
    let aur_helper = distro
        .active_aur_helper(prefs.preferred_aur_helper.as_deref())
        .map(str::to_string);

    on_step(&format!("Checking {}, Flatpak, and release updates...", distro.pm.label()));

    let (sys_updates, flatpak_updates, aur_updates, snap_updates, release_updates) = thread::scope(|s| {
        let h_sys = s.spawn(|| check_distro_sys_updates(distro.pm, cancel));

        let h_flat = s.spawn(|| {
            if !distro.has_flatpak {
                return Vec::new();
            }
            let mut cmd = Command::new("flatpak");
            cmd.args(["remote-ls", "--updates", "--columns=name,application,version"]);
            let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(25)) else {
                return Vec::new();
            };
            if !out.status.success() {
                return Vec::new();
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| {
                    let parts: Vec<&str> = line.split('\t').collect();
                    if parts.len() < 2 {
                        return None;
                    }
                    let name = parts[0].trim();
                    let app_id = parts[1].trim().to_string();
                    if app_id.is_empty() {
                        return None;
                    }
                    let version = parts
                        .get(2)
                        .map(|v| v.trim().to_string())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| "latest".to_string());
                    Some(make_update(
                        if name.is_empty() { app_id.clone() } else { name.to_string() },
                        "installed".to_string(),
                        version,
                        AppSource::Flatpak,
                        "Flathub",
                        Some(app_id),
                    ))
                })
                .collect::<Vec<_>>()
        });

        let h_aur = s.spawn(|| {
            let Some(ref helper) = aur_helper else {
                return Vec::new();
            };
            let mut cmd = Command::new(helper);
            cmd.args(["-Qua"]);
            runner::run_output(&mut cmd, cancel, Duration::from_secs(25))
                .ok()
                .filter(|out| out.status.success())
                .map(|out| {
                    parse_arrow_updates(&String::from_utf8_lossy(&out.stdout), AppSource::Aur, "AUR")
                })
                .unwrap_or_default()
        });

        let h_snap = s.spawn(|| {
            if !distro.has_snap {
                return Vec::new();
            }
            let mut cmd = Command::new("snap");
            cmd.args(["refresh", "--list"]);
            let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(20)) else {
                return Vec::new();
            };
            if !out.status.success() {
                return Vec::new();
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        Some(make_update(
                            parts[0].to_string(),
                            "installed".to_string(),
                            parts[1].to_string(),
                            AppSource::Snap,
                            "Snapcraft",
                            None,
                        ))
                    } else {
                        None
                    }
                })
                .collect()
        });

        let h_rel = s.spawn(|| crate::catalog::release_updater::check_all_release_sources(cancel));

        (
            h_sys.join().unwrap_or_default(),
            h_flat.join().unwrap_or_default(),
            h_aur.join().unwrap_or_default(),
            h_snap.join().unwrap_or_default(),
            h_rel.join().unwrap_or_default(),
        )
    });

    let mut updates = Vec::with_capacity(
        release_updates.len()
            + aur_updates.len()
            + flatpak_updates.len()
            + snap_updates.len()
            + sys_updates.len(),
    );
    updates.extend(release_updates);
    updates.extend(aur_updates);
    updates.extend(flatpak_updates);
    updates.extend(snap_updates);
    updates.extend(sys_updates);
    updates
}

fn check_distro_sys_updates(
    pm: PackageManagerKind,
    cancel: Option<&Arc<AtomicBool>>,
) -> Vec<AvailableUpdate> {
    match pm {
        PackageManagerKind::Pacman => {
            let mut cmd = Command::new("checkupdates");
            if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(25)) {
                if out.status.success() {
                    return parse_arrow_updates(
                        &String::from_utf8_lossy(&out.stdout),
                        AppSource::Pacman,
                        "Official Arch",
                    );
                }
            }
            let mut fallback = Command::new("pacman");
            fallback.args(["-Qu"]);
            if let Ok(out) = runner::run_output(&mut fallback, cancel, Duration::from_secs(15)) {
                if out.status.success() {
                    return parse_arrow_updates(
                        &String::from_utf8_lossy(&out.stdout),
                        AppSource::Pacman,
                        "Official Arch",
                    );
                }
            }
            Vec::new()
        }
        PackageManagerKind::Apt => {
            let mut cmd = Command::new("apt");
            cmd.args(["list", "--upgradable"]);
            runner::run_output(&mut cmd, cancel, Duration::from_secs(25))
                .ok()
                .filter(|o| o.status.success())
                .map(|o| parse_apt_upgradable(&String::from_utf8_lossy(&o.stdout)))
                .unwrap_or_default()
        }
        PackageManagerKind::Dnf => {
            let mut cmd = Command::new("dnf");
            cmd.args(["check-update", "-q"]);
            runner::run_output(&mut cmd, cancel, Duration::from_secs(30))
                .ok()
                .filter(|o| o.status.code() == Some(100) || o.status.success())
                .map(|o| parse_dnf_updates(&String::from_utf8_lossy(&o.stdout)))
                .unwrap_or_default()
        }
        PackageManagerKind::Zypper => {
            let mut cmd = Command::new("zypper");
            cmd.args(["--non-interactive", "list-updates"]);
            runner::run_output(&mut cmd, cancel, Duration::from_secs(30))
                .ok()
                .filter(|o| o.status.success())
                .map(|o| parse_zypper_updates(&String::from_utf8_lossy(&o.stdout)))
                .unwrap_or_default()
        }
        PackageManagerKind::Universal => Vec::new(),
    }
}

fn build_aur_command(helper: &str, pkgs: &[&str]) -> Command {
    let mut cmd = Command::new(helper);
    if helper == "paru" {
        cmd.args(["-S", "--noconfirm", "--skipreview", "--sudo", "/usr/bin/pkexec"]);
    } else {
        cmd.args([
            "-S",
            "--noconfirm",
            "--answerdiff",
            "None",
            "--answerclean",
            "None",
            "--sudo",
            "/usr/bin/pkexec",
        ]);
    }
    cmd.args(pkgs);
    cmd
}

fn stream_cmd(
    cmd: &mut Command,
    label: &str,
    cancel: Option<&Arc<AtomicBool>>,
    timeout_secs: u64,
    on_progress: &mut impl FnMut(ProgressSnapshot),
) -> Result<(), String> {
    runner::run_streaming(cmd, cancel, Some(Duration::from_secs(timeout_secs)), &mut |line| {
        on_progress(ProgressSnapshot {
            label: label.to_string(),
            detail: line.to_string(),
            fraction: None,
        });
    })
}

pub fn run_package_update_with_progress(
    update: &AvailableUpdate,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: impl FnMut(ProgressSnapshot),
) -> Result<(), String> {
    if update.download_url.is_some() {
        return crate::catalog::release_updater::execute_release_update_with_progress(
            update,
            cancel,
            on_progress,
        )
        .map(|_| ());
    }

    let label = format!("Updating {}", update.package_name);
    on_progress(ProgressSnapshot {
        label: label.clone(),
        detail: format!("Running {} update...", update.source.label()),
        fraction: None,
    });

    match update.source {
        AppSource::Pacman => {
            let mut cmd = Command::new("pkexec");
            cmd.args(["pacman", "-S", "--noconfirm", &update.package_name]);
            stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)
        }
        AppSource::Apt => {
            let mut cmd = Command::new("pkexec");
            cmd.args(["apt-get", "install", "-y", "--only-upgrade", &update.package_name]);
            stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)
        }
        AppSource::Dnf => {
            let mut cmd = Command::new("pkexec");
            cmd.args(["dnf", "upgrade", "-y", &update.package_name]);
            stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)
        }
        AppSource::Zypper => {
            let mut cmd = Command::new("pkexec");
            cmd.args(["zypper", "--non-interactive", "update", &update.package_name]);
            stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)
        }
        AppSource::Flatpak => {
            let id = update.target_app_id.as_deref().unwrap_or(&update.package_name);
            let mut cmd = Command::new("flatpak");
            cmd.args(["update", "-y", id]);
            stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)
        }
        AppSource::Snap => {
            let mut cmd = Command::new("pkexec");
            cmd.args(["snap", "refresh", &update.package_name]);
            stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)
        }
        AppSource::Aur => {
            let distro = detect_distro();
            let prefs = db::load_ui_prefs();
            let helper = distro
                .active_aur_helper(prefs.preferred_aur_helper.as_deref())
                .ok_or_else(|| "No AUR helper (yay/paru) found".to_string())?;
            let mut cmd = build_aur_command(helper, &[update.package_name.as_str()]);
            stream_cmd(&mut cmd, &label, cancel, 3600, &mut on_progress)
        }
        _ => Err("Updates not supported for this source".to_string()),
    }
}

pub fn run_batch_updates(
    updates: &[AvailableUpdate],
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: impl FnMut(ProgressSnapshot),
) -> Result<usize, String> {
    let mut completed = 0usize;

    let releases: Vec<_> = updates.iter().filter(|u| u.download_url.is_some()).collect();
    let sys_pkgs: Vec<_> = updates
        .iter()
        .filter(|u| u.download_url.is_none() && u.source.is_system_repo())
        .collect();
    let flatpaks: Vec<&str> = updates
        .iter()
        .filter(|u| u.download_url.is_none() && u.source == AppSource::Flatpak)
        .filter_map(|u| u.target_app_id.as_deref().or(Some(u.package_name.as_str())))
        .collect();
    let snaps: Vec<&str> = updates
        .iter()
        .filter(|u| u.download_url.is_none() && u.source == AppSource::Snap)
        .map(|u| u.package_name.as_str())
        .collect();
    let aur_pkgs: Vec<&str> = updates
        .iter()
        .filter(|u| u.download_url.is_none() && u.source == AppSource::Aur)
        .map(|u| u.package_name.as_str())
        .collect();

    for rel in releases {
        if runner::is_cancelled(cancel) {
            return Err("Cancelled".to_string());
        }
        crate::catalog::release_updater::execute_release_update_with_progress(
            rel,
            cancel,
            &mut on_progress,
        )?;
        completed += 1;
    }

    if !sys_pkgs.is_empty() {
        if runner::is_cancelled(cancel) {
            return Err("Cancelled".to_string());
        }
        let count = sys_pkgs.len();
        let distro = detect_distro();
        let label = format!("Updating {count} {} packages", distro.pm.label());
        on_progress(ProgressSnapshot {
            label: label.clone(),
            detail: "Applying system updates...".to_string(),
            fraction: None,
        });
        let mut cmd = Command::new("pkexec");
        match distro.pm {
            PackageManagerKind::Pacman => {
                cmd.args(["pacman", "-Syu", "--noconfirm"]);
            }
            PackageManagerKind::Apt => {
                cmd.args(["sh", "-c", "apt-get update && apt-get upgrade -y"]);
            }
            PackageManagerKind::Dnf => {
                cmd.args(["dnf", "upgrade", "-y"]);
            }
            PackageManagerKind::Zypper => {
                cmd.args(["zypper", "--non-interactive", "update"]);
            }
            PackageManagerKind::Universal => {}
        }
        if distro.pm != PackageManagerKind::Universal {
            stream_cmd(&mut cmd, &label, cancel, 3600, &mut on_progress)?;
            completed += count;
        }
    }

    if !flatpaks.is_empty() {
        if runner::is_cancelled(cancel) {
            return Err("Cancelled".to_string());
        }
        let count = flatpaks.len();
        let label = format!("Updating {count} Flatpaks");
        on_progress(ProgressSnapshot {
            label: label.clone(),
            detail: "Running flatpak update -y...".to_string(),
            fraction: None,
        });
        let mut cmd = Command::new("flatpak");
        cmd.args(["update", "-y"]);
        cmd.args(&flatpaks);
        stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)?;
        completed += count;
    }

    if !snaps.is_empty() {
        if runner::is_cancelled(cancel) {
            return Err("Cancelled".to_string());
        }
        let count = snaps.len();
        let label = format!("Updating {count} Snap packages");
        let mut cmd = Command::new("pkexec");
        cmd.args(["snap", "refresh"]);
        cmd.args(&snaps);
        stream_cmd(&mut cmd, &label, cancel, 1800, &mut on_progress)?;
        completed += count;
    }

    if !aur_pkgs.is_empty() {
        if runner::is_cancelled(cancel) {
            return Err("Cancelled".to_string());
        }
        let distro = detect_distro();
        let prefs = db::load_ui_prefs();
        if let Some(helper) = distro.active_aur_helper(prefs.preferred_aur_helper.as_deref()) {
            let count = aur_pkgs.len();
            let label = format!("Updating {count} AUR packages");
            on_progress(ProgressSnapshot {
                label: label.clone(),
                detail: format!("Building AUR updates with {helper}..."),
                fraction: None,
            });
            let mut cmd = build_aur_command(helper, &aur_pkgs);
            stream_cmd(&mut cmd, &label, cancel, 3600, &mut on_progress)?;
            completed += count;
        }
    }

    Ok(completed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apt_and_dnf_updates() {
        let apt = "firefox/noble-updates 132.0 amd64 [upgradable from: 131.0]\n";
        let apt_res = parse_apt_upgradable(apt);
        assert_eq!(apt_res.len(), 1);
        assert_eq!(apt_res[0].package_name, "firefox");
        assert_eq!(apt_res[0].current_version, "131.0");
        assert_eq!(apt_res[0].new_version, "132.0");

        let dnf = "Last metadata expiration check: 0:10:00 ago\nvim-enhanced.x86_64  2:9.1.700-1.fc41  updates\n";
        let dnf_res = parse_dnf_updates(dnf);
        assert_eq!(dnf_res.len(), 1);
        assert_eq!(dnf_res[0].package_name, "vim-enhanced");
        assert_eq!(dnf_res[0].new_version, "2:9.1.700-1.fc41");
    }
}
