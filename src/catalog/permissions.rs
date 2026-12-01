use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use crate::runner;

#[derive(Debug, Clone)]
pub struct FlatpakPermissionItem {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub flag_on: &'static str,
    pub flag_off: &'static str,
    pub enabled: bool,
}

pub fn parse_permissions_output(raw: &str) -> Vec<FlatpakPermissionItem> {
    let mut shared = String::new();
    let mut sockets = String::new();
    let mut filesystems = String::new();
    let mut devices = String::new();
    let mut in_context = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_context = trimmed == "[Context]";
            continue;
        }
        if !in_context {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            match k.trim() {
                "shared" => shared = v.trim().to_string(),
                "sockets" => sockets = v.trim().to_string(),
                "filesystems" => filesystems = v.trim().to_string(),
                "devices" => devices = v.trim().to_string(),
                _ => {}
            }
        }
    }

    let has_tok = |field: &str, tok: &str| -> bool {
        field
            .split(';')
            .map(str::trim)
            .any(|p| p == tok)
    };

    vec![
        FlatpakPermissionItem {
            key: "network",
            label: "Network access",
            description: "Connect to the internet and local LAN",
            flag_on: "--share=network",
            flag_off: "--unshare=network",
            enabled: has_tok(&shared, "network"),
        },
        FlatpakPermissionItem {
            key: "wayland",
            label: "Wayland windowing",
            description: "Native Wayland display protocol support",
            flag_on: "--socket=wayland",
            flag_off: "--nosocket=wayland",
            enabled: has_tok(&sockets, "wayland"),
        },
        FlatpakPermissionItem {
            key: "x11",
            label: "X11 / XWayland",
            description: "Legacy X11 socket display access",
            flag_on: "--socket=x11",
            flag_off: "--nosocket=x11",
            enabled: has_tok(&sockets, "x11") || has_tok(&sockets, "fallback-x11"),
        },
        FlatpakPermissionItem {
            key: "home",
            label: "Home directory files",
            description: "Read and write files inside ~/",
            flag_on: "--filesystem=home",
            flag_off: "--nofilesystem=home",
            enabled: has_tok(&filesystems, "home") || has_tok(&filesystems, "host"),
        },
        FlatpakPermissionItem {
            key: "dri",
            label: "GPU hardware acceleration",
            description: "OpenGL / Vulkan rendering via /dev/dri",
            flag_on: "--device=dri",
            flag_off: "--nodevice=dri",
            enabled: has_tok(&devices, "dri") || has_tok(&devices, "all"),
        },
        FlatpakPermissionItem {
            key: "audio",
            label: "Audio / PulseAudio",
            description: "Play sound and access PipeWire/PulseAudio",
            flag_on: "--socket=pulseaudio",
            flag_off: "--nosocket=pulseaudio",
            enabled: has_tok(&sockets, "pulseaudio"),
        },
    ]
}

pub fn load_flatpak_permissions(
    app_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<FlatpakPermissionItem>, String> {
    let mut cmd = Command::new("flatpak");
    cmd.args(["info", "--show-permissions", app_id]);
    let out = runner::run_output(&mut cmd, cancel, Duration::from_secs(10))?;
    if !out.status.success() {
        return Err(format!("Could not read Flatpak permissions for {app_id}"));
    }
    Ok(parse_permissions_output(&String::from_utf8_lossy(&out.stdout)))
}

pub fn apply_flatpak_override(app_id: &str, flag: &str) -> Result<(), String> {
    let mut cmd = Command::new("flatpak");
    cmd.args(["override", "--user", flag, app_id]);
    let out = runner::run_output(&mut cmd, None, Duration::from_secs(10))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("flatpak override failed: {err}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flatpak_context_permissions() {
        let sample = "[Context]\nshared=network;ipc;\nsockets=wayland;pulseaudio;\nfilesystems=home;xdg-download;\ndevices=dri;\n";
        let items = parse_permissions_output(sample);
        assert!(items.iter().find(|i| i.key == "network").unwrap().enabled);
        assert!(items.iter().find(|i| i.key == "wayland").unwrap().enabled);
        assert!(!items.iter().find(|i| i.key == "x11").unwrap().enabled);
        assert!(items.iter().find(|i| i.key == "home").unwrap().enabled);
        assert!(items.iter().find(|i| i.key == "dri").unwrap().enabled);
        assert!(items.iter().find(|i| i.key == "audio").unwrap().enabled);
    }
}
