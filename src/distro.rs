use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use crate::models::AppSource;
use crate::runner;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManagerKind {
    Pacman,
    Apt,
    Dnf,
    Zypper,
    Universal,
}

impl PackageManagerKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pacman => "Pacman",
            Self::Apt => "APT",
            Self::Dnf => "DNF",
            Self::Zypper => "Zypper",
            Self::Universal => "System",
        }
    }

    pub fn system_source(self) -> AppSource {
        match self {
            Self::Pacman => AppSource::Pacman,
            Self::Apt => AppSource::Apt,
            Self::Dnf => AppSource::Dnf,
            Self::Zypper => AppSource::Zypper,
            Self::Universal => AppSource::Manual,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DistroInfo {
    pub os_name: String,
    pub os_id: String,
    pub pm: PackageManagerKind,
    pub aur_helpers: Vec<String>,
    pub has_flatpak: bool,
    pub has_snap: bool,
    pub has_paccache: bool,
    pub has_notify_send: bool,
    pub has_systemctl: bool,
    pub has_sha256sum: bool,
}

impl DistroInfo {
    pub fn active_aur_helper(&self, preferred: Option<&str>) -> Option<&str> {
        if let Some(pref) = preferred {
            if let Some(found) = self.aur_helpers.iter().find(|h| h.as_str() == pref) {
                return Some(found.as_str());
            }
        }
        self.aur_helpers.first().map(String::as_str)
    }

    pub fn hub_subtitle(&self) -> String {
        if self.os_name.is_empty() {
            "Universal App Hub".to_string()
        } else {
            format!("{} Hub", self.os_name)
        }
    }
}

pub fn command_exists(bin: &str) -> bool {
    let Some(path_env) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_env).any(|dir| {
        let candidate = dir.join(bin);
        candidate.is_file()
    })
}

pub fn parse_os_release(content: &str) -> (String, String) {
    let mut name = String::new();
    let mut pretty = String::new();
    let mut id = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let unquoted = v.trim().trim_matches('"').trim_matches('\'');
            match k.trim() {
                "PRETTY_NAME" => pretty = unquoted.to_string(),
                "NAME" => name = unquoted.to_string(),
                "ID" => id = unquoted.to_lowercase(),
                _ => {}
            }
        }
    }

    let display = if !pretty.is_empty() {
        pretty
    } else if !name.is_empty() {
        name
    } else {
        "Linux".to_string()
    };
    (display, if id.is_empty() { "linux".to_string() } else { id })
}

pub fn detect_distro() -> &'static DistroInfo {
    static INFO: OnceLock<DistroInfo> = OnceLock::new();
    INFO.get_or_init(|| {
        let os_raw = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let (os_name, os_id) = parse_os_release(&os_raw);

        let pm = if command_exists("pacman") {
            PackageManagerKind::Pacman
        } else if command_exists("apt-get") || command_exists("dpkg-query") {
            PackageManagerKind::Apt
        } else if command_exists("dnf") {
            PackageManagerKind::Dnf
        } else if command_exists("zypper") {
            PackageManagerKind::Zypper
        } else {
            PackageManagerKind::Universal
        };

        let mut aur_helpers = Vec::new();
        if pm == PackageManagerKind::Pacman {
            for helper in ["yay", "paru"] {
                if command_exists(helper) {
                    aur_helpers.push(helper.to_string());
                }
            }
        }

        DistroInfo {
            os_name,
            os_id,
            pm,
            aur_helpers,
            has_flatpak: command_exists("flatpak"),
            has_snap: command_exists("snap"),
            has_paccache: command_exists("paccache"),
            has_notify_send: command_exists("notify-send"),
            has_systemctl: command_exists("systemctl"),
            has_sha256sum: command_exists("sha256sum"),
        }
    })
}

pub struct HealthStatus {
    pub has_polkit_agent: bool,
    pub pacman_lock_stale: bool,
    pub pacman_running: bool,
    pub timer_enabled: bool,
}

pub fn check_health_status() -> HealthStatus {
    let has_polkit_agent = scan_proc_for_keywords(&[
        "polkit",
        "lxqt-policykit",
        "xfce-polkit",
        "mate-polkit",
        "hyprexpo",
        "polkit-gnome",
        "polkit-kde",
        "gnome-shell",
    ]);

    let lock_exists = Path::new("/var/lib/pacman/db.lck").exists();
    let pacman_running = lock_exists && scan_proc_for_keywords(&["pacman", "yay", "paru"]);
    let pacman_lock_stale = lock_exists && !pacman_running;
    let timer_enabled = is_update_timer_enabled();

    HealthStatus {
        has_polkit_agent,
        pacman_lock_stale,
        pacman_running,
        timer_enabled,
    }
}

fn scan_proc_for_keywords(needles: &[&str]) -> bool {
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmdline = String::from_utf8_lossy(&raw).to_lowercase();
        if needles.iter().any(|n| cmdline.contains(n)) {
            return true;
        }
    }
    false
}

pub fn clear_stale_pacman_lock() -> Result<(), String> {
    let lock = Path::new("/var/lib/pacman/db.lck");
    if !lock.exists() {
        return Ok(());
    }
    if scan_proc_for_keywords(&["pacman", "yay", "paru"]) {
        return Err("Pacman or AUR helper is currently running — cannot unlock safely".to_string());
    }
    let mut cmd = Command::new("pkexec");
    cmd.args(["rm", "-f", "/var/lib/pacman/db.lck"]);
    let out = runner::run_output(&mut cmd, None, Duration::from_secs(30))?;
    if !out.status.success() {
        return Err("Failed to remove /var/lib/pacman/db.lck".to_string());
    }
    Ok(())
}

pub fn is_update_timer_enabled() -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    home.join(".config/systemd/user/installxs-updates.timer").exists()
}

pub fn set_update_timer_enabled(enabled: bool) -> Result<(), String> {
    let Some(home) = dirs::home_dir() else {
        return Err("Could not locate home directory".to_string());
    };
    let systemd_dir = home.join(".config/systemd/user");
    let service_path = systemd_dir.join("installxs-updates.service");
    let timer_path = systemd_dir.join("installxs-updates.timer");

    if !enabled {
        if command_exists("systemctl") {
            let mut cmd = Command::new("systemctl");
            cmd.args(["--user", "disable", "--now", "installxs-updates.timer"]);
            let _ = runner::run_output(&mut cmd, None, Duration::from_secs(10));
        }
        let _ = fs::remove_file(&timer_path);
        let _ = fs::remove_file(&service_path);
        return Ok(());
    }

    fs::create_dir_all(&systemd_dir).map_err(|e| format!("Failed creating systemd dir: {e}"))?;
    let exe = env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "installxs".to_string());

    let service_unit = format!(
        "[Unit]\nDescription=InstallXS Background Update Notifier\n\n[Service]\nType=oneshot\nExecStart=\"{exe}\" --notify-updates\n"
    );
    let timer_unit = "[Unit]\nDescription=Check for InstallXS updates every 6 hours\n\n[Timer]\nOnBootSec=10m\nOnUnitActiveSec=6h\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n";

    fs::write(&service_path, service_unit).map_err(|e| e.to_string())?;
    fs::write(&timer_path, timer_unit).map_err(|e| e.to_string())?;

    if command_exists("systemctl") {
        let mut reload = Command::new("systemctl");
        reload.args(["--user", "daemon-reload"]);
        let _ = runner::run_output(&mut reload, None, Duration::from_secs(10));

        let mut enable = Command::new("systemctl");
        enable.args(["--user", "enable", "--now", "installxs-updates.timer"]);
        let out = runner::run_output(&mut enable, None, Duration::from_secs(10))?;
        if !out.status.success() {
            return Err("Could not enable systemd user timer".to_string());
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_os_release_for_multiple_distros() {
        let arch = "NAME=\"CachyOS\"\nPRETTY_NAME=\"CachyOS Linux\"\nID=cachyos\n";
        assert_eq!(parse_os_release(arch), ("CachyOS Linux".into(), "cachyos".into()));

        let deb = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n";
        assert_eq!(parse_os_release(deb), ("Ubuntu 24.04.1 LTS".into(), "ubuntu".into()));

        let fed = "NAME=\"Fedora Linux\"\nID=\"fedora\"\n";
        assert_eq!(parse_os_release(fed), ("Fedora Linux".into(), "fedora".into()));
    }
}
