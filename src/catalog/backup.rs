use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use chrono::Utc;

use crate::db;
use crate::distro::{detect_distro, PackageManagerKind};
use crate::models::BackupBundle;
use crate::runner::{self, ProgressSnapshot};

fn collect_lines(cmd: &mut Command) -> Vec<String> {
    runner::run_output(cmd, None, Duration::from_secs(15))
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.split_whitespace().next())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn create_backup_bundle() -> Result<BackupBundle, String> {
    let distro = detect_distro();
    let mut arch_packages = Vec::new();
    let mut aur_packages = Vec::new();
    let mut apt_packages = Vec::new();
    let mut dnf_packages = Vec::new();
    let mut zypper_packages = Vec::new();

    match distro.pm {
        PackageManagerKind::Pacman => {
            arch_packages = collect_lines(Command::new("pacman").arg("-Qne"));
            aur_packages = collect_lines(Command::new("pacman").arg("-Qme"));
        }
        PackageManagerKind::Apt => {
            apt_packages = collect_lines(Command::new("apt-mark").arg("showmanual"));
        }
        PackageManagerKind::Dnf => {
            dnf_packages = collect_lines(Command::new("dnf").args(["repoquery", "--userinstalled", "--qf", "%{name}"]));
        }
        PackageManagerKind::Zypper => {
            zypper_packages = collect_lines(Command::new("rpm").args(["-qa", "--qf", "%{NAME}\n"]));
        }
        PackageManagerKind::Universal => {}
    }

    let flatpaks = if distro.has_flatpak {
        collect_lines(Command::new("flatpak").args(["list", "--app", "--columns=application"]))
    } else {
        Vec::new()
    };

    let managed_db = db::load_database();

    Ok(BackupBundle {
        export_date: Utc::now(),
        distro_id: Some(distro.os_id.clone()),
        arch_packages,
        aur_packages,
        apt_packages,
        dnf_packages,
        zypper_packages,
        flatpaks,
        managed_apps: managed_db.apps,
    })
}

pub fn export_backup_to_file(destination: &Path) -> Result<PathBuf, String> {
    let bundle = create_backup_bundle()?;
    let json = serde_json::to_string_pretty(&bundle)
        .map_err(|e| format!("Failed to serialize backup bundle: {e}"))?;
    fs::write(destination, json).map_err(|e| format!("Failed to write backup file: {e}"))?;

    let restore_script_path = destination.with_file_name("installxs-restore.sh");
    let script = generate_restore_script(&bundle);
    let _ = fs::write(&restore_script_path, script);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(&restore_script_path) {
            let mut perms = metadata.permissions();
            perms.set_mode(0o755);
            let _ = fs::set_permissions(&restore_script_path, perms);
        }
    }

    Ok(destination.to_path_buf())
}

pub fn generate_restore_script(bundle: &BackupBundle) -> String {
    let mut script = String::new();
    script.push_str("#!/usr/bin/env bash\n");
    script.push_str("# InstallXS Auto-Restore Script\n");
    script.push_str("set -e\n\n");

    if !bundle.arch_packages.is_empty() {
        script.push_str(&format!(
            "sudo pacman -S --needed --noconfirm {}\n\n",
            bundle.arch_packages.join(" ")
        ));
    }
    if !bundle.aur_packages.is_empty() {
        script.push_str(&format!(
            "yay -S --needed --noconfirm {}\n\n",
            bundle.aur_packages.join(" ")
        ));
    }
    if !bundle.apt_packages.is_empty() {
        script.push_str(&format!(
            "sudo apt-get update && sudo apt-get install -y {}\n\n",
            bundle.apt_packages.join(" ")
        ));
    }
    if !bundle.dnf_packages.is_empty() {
        script.push_str(&format!(
            "sudo dnf install -y {}\n\n",
            bundle.dnf_packages.join(" ")
        ));
    }
    if !bundle.zypper_packages.is_empty() {
        script.push_str(&format!(
            "sudo zypper --non-interactive install {}\n\n",
            bundle.zypper_packages.join(" ")
        ));
    }
    if !bundle.flatpaks.is_empty() {
        for fp in &bundle.flatpaks {
            script.push_str(&format!("flatpak install -y flathub {fp}\n"));
        }
    }

    script
}

#[derive(Debug, Clone)]
pub struct RestorePlan {
    pub source_path: PathBuf,
    pub export_date: String,
    pub source_distro: Option<String>,
    pub host_pm_label: &'static str,
    pub missing_system: Vec<String>,
    pub missing_aur: Vec<String>,
    pub missing_flatpaks: Vec<String>,
    pub already_installed_count: usize,
    pub managed_app_names: Vec<String>,
}

impl RestorePlan {
    pub fn total_missing(&self) -> usize {
        self.missing_system.len() + self.missing_aur.len() + self.missing_flatpaks.len()
    }
}

pub fn build_restore_plan(
    source_path: PathBuf,
    bundle: &BackupBundle,
    pm: PackageManagerKind,
    installed_system: &HashSet<String>,
    installed_flatpaks: &HashSet<String>,
) -> RestorePlan {
    let mut missing_system = Vec::new();
    let mut missing_aur = Vec::new();
    let mut missing_flatpaks = Vec::new();
    let mut already_installed_count = 0usize;

    let bundle_sys: &[String] = match pm {
        PackageManagerKind::Pacman => &bundle.arch_packages,
        PackageManagerKind::Apt => &bundle.apt_packages,
        PackageManagerKind::Dnf => &bundle.dnf_packages,
        PackageManagerKind::Zypper => &bundle.zypper_packages,
        PackageManagerKind::Universal => &[],
    };

    for pkg in bundle_sys {
        if installed_system.contains(pkg) {
            already_installed_count += 1;
        } else {
            missing_system.push(pkg.clone());
        }
    }

    if pm == PackageManagerKind::Pacman {
        for pkg in &bundle.aur_packages {
            if installed_system.contains(pkg) {
                already_installed_count += 1;
            } else {
                missing_aur.push(pkg.clone());
            }
        }
    }

    for fp in &bundle.flatpaks {
        if installed_flatpaks.contains(fp) {
            already_installed_count += 1;
        } else {
            missing_flatpaks.push(fp.clone());
        }
    }

    RestorePlan {
        source_path,
        export_date: bundle.export_date.format("%Y-%m-%d %H:%M UTC").to_string(),
        source_distro: bundle.distro_id.clone(),
        host_pm_label: pm.label(),
        missing_system,
        missing_aur,
        missing_flatpaks,
        already_installed_count,
        managed_app_names: bundle.managed_apps.iter().map(|a| a.name.clone()).collect(),
    }
}

fn query_installed_system_pkgs(pm: PackageManagerKind) -> HashSet<String> {
    let list = match pm {
        PackageManagerKind::Pacman => collect_lines(Command::new("pacman").arg("-Qq")),
        PackageManagerKind::Apt => collect_lines(Command::new("dpkg-query").args(["-W", "-f=${Package}\n"])),
        PackageManagerKind::Dnf | PackageManagerKind::Zypper => {
            collect_lines(Command::new("rpm").args(["-qa", "--qf", "%{NAME}\n"]))
        }
        PackageManagerKind::Universal => Vec::new(),
    };
    list.into_iter().collect()
}

pub fn load_and_plan_restore(path: &Path) -> Result<RestorePlan, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("Failed to read backup file: {e}"))?;
    let bundle: BackupBundle =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid InstallXS backup JSON: {e}"))?;

    let distro = detect_distro();
    let installed_sys = query_installed_system_pkgs(distro.pm);
    let installed_flatpaks: HashSet<String> = if distro.has_flatpak {
        collect_lines(Command::new("flatpak").args(["list", "--app", "--columns=application"]))
            .into_iter()
            .collect()
    } else {
        HashSet::new()
    };

    Ok(build_restore_plan(
        path.to_path_buf(),
        &bundle,
        distro.pm,
        &installed_sys,
        &installed_flatpaks,
    ))
}

pub fn execute_restore_plan(
    plan: &RestorePlan,
    include_system: bool,
    include_aur: bool,
    include_flatpak: bool,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_progress: impl FnMut(ProgressSnapshot),
) -> Result<usize, String> {
    let distro = detect_distro();
    let prefs = db::load_ui_prefs();
    let mut installed = 0usize;

    if include_system && !plan.missing_system.is_empty() && distro.pm != PackageManagerKind::Universal {
        let label = format!("Restoring {} {} packages", plan.missing_system.len(), distro.pm.label());
        on_progress(ProgressSnapshot {
            label: label.clone(),
            detail: "Installing missing system packages...".to_string(),
            fraction: None,
        });
        let mut cmd = Command::new("pkexec");
        match distro.pm {
            PackageManagerKind::Pacman => {
                cmd.args(["pacman", "-S", "--needed", "--noconfirm"]).args(&plan.missing_system);
            }
            PackageManagerKind::Apt => {
                cmd.args(["apt-get", "install", "-y"]).args(&plan.missing_system);
            }
            PackageManagerKind::Dnf => {
                cmd.args(["dnf", "install", "-y"]).args(&plan.missing_system);
            }
            PackageManagerKind::Zypper => {
                cmd.args(["zypper", "--non-interactive", "install"]).args(&plan.missing_system);
            }
            PackageManagerKind::Universal => {}
        }
        runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(3600)), &mut |line| {
            on_progress(ProgressSnapshot {
                label: label.clone(),
                detail: line.to_string(),
                fraction: None,
            });
        })?;
        installed += plan.missing_system.len();
    }

    if include_aur && !plan.missing_aur.is_empty() {
        if runner::is_cancelled(cancel) {
            return Err("Restore cancelled".to_string());
        }
        if let Some(helper) = distro.active_aur_helper(prefs.preferred_aur_helper.as_deref()) {
            let label = format!("Restoring {} AUR packages", plan.missing_aur.len());
            let mut cmd = Command::new(helper);
            if helper == "paru" {
                cmd.args(["-S", "--needed", "--noconfirm", "--skipreview", "--sudo", "/usr/bin/pkexec"]);
            } else {
                cmd.args([
                    "-S",
                    "--needed",
                    "--noconfirm",
                    "--answerdiff",
                    "None",
                    "--answerclean",
                    "None",
                    "--sudo",
                    "/usr/bin/pkexec",
                ]);
            }
            cmd.args(&plan.missing_aur);
            runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(3600)), &mut |line| {
                on_progress(ProgressSnapshot {
                    label: label.clone(),
                    detail: line.to_string(),
                    fraction: None,
                });
            })?;
            installed += plan.missing_aur.len();
        }
    }

    if include_flatpak && !plan.missing_flatpaks.is_empty() && distro.has_flatpak {
        if runner::is_cancelled(cancel) {
            return Err("Restore cancelled".to_string());
        }
        let label = format!("Restoring {} Flatpak apps", plan.missing_flatpaks.len());
        let mut cmd = Command::new("flatpak");
        cmd.args(["install", "-y", "flathub"]).args(&plan.missing_flatpaks);
        runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(1800)), &mut |line| {
            on_progress(ProgressSnapshot {
                label: label.clone(),
                detail: line.to_string(),
                fraction: None,
            });
        })?;
        installed += plan.missing_flatpaks.len();
    }

    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_only_missing_packages_for_restore() {
        let bundle = BackupBundle {
            export_date: Utc::now(),
            distro_id: Some("arch".into()),
            arch_packages: vec!["firefox".into(), "btop".into()],
            aur_packages: vec!["yay-bin".into(), "helium-bin".into()],
            apt_packages: vec!["curl".into()],
            dnf_packages: vec![],
            zypper_packages: vec![],
            flatpaks: vec!["com.spotify.Client".into(), "org.gimp.GIMP".into()],
            managed_apps: vec![],
        };
        let installed_arch: HashSet<String> = ["firefox", "yay-bin"].into_iter().map(String::from).collect();
        let installed_fp: HashSet<String> = ["org.gimp.GIMP"].into_iter().map(String::from).collect();

        let plan = build_restore_plan(
            PathBuf::from("/tmp/b.json"),
            &bundle,
            PackageManagerKind::Pacman,
            &installed_arch,
            &installed_fp,
        );
        assert_eq!(plan.already_installed_count, 3);
        assert_eq!(plan.missing_system, vec!["btop"]);
        assert_eq!(plan.missing_aur, vec!["helium-bin"]);
        assert_eq!(plan.missing_flatpaks, vec!["com.spotify.Client"]);
    }
}
