use std::collections::HashSet;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use serde::Deserialize;

use crate::db;
use crate::distro::{detect_distro, PackageManagerKind};
use crate::models::{StorePackage, StoreSource};
use crate::runner;

#[derive(Debug, Deserialize)]
struct AurResponse {
    results: Option<Vec<AurItem>>,
}

#[derive(Debug, Deserialize)]
struct AurItem {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Description")]
    description: Option<String>,
    #[serde(rename = "Version")]
    version: Option<String>,
    #[serde(rename = "NumVotes")]
    num_votes: Option<u64>,
    #[serde(rename = "Popularity")]
    popularity: Option<f64>,
    #[serde(rename = "OutOfDate")]
    out_of_date: Option<u64>,
}

fn url_encode(input: &str) -> String {
    let mut encoded = String::new();
    for b in input.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(b as char);
            }
            _ => {
                encoded.push_str(&format!("%{:02X}", b));
            }
        }
    }
    encoded
}

fn query_installed_sets() -> (HashSet<String>, HashSet<String>) {
    let distro = detect_distro();
    thread::scope(|s| {
        let h_sys = s.spawn(|| {
            let mut cmd = match distro.pm {
                PackageManagerKind::Pacman => {
                    let mut c = Command::new("pacman");
                    c.arg("-Qq");
                    c
                }
                PackageManagerKind::Apt => {
                    let mut c = Command::new("dpkg-query");
                    c.args(["-W", "-f=${Package}\n"]);
                    c
                }
                PackageManagerKind::Dnf | PackageManagerKind::Zypper => {
                    let mut c = Command::new("rpm");
                    c.args(["-qa", "--qf", "%{NAME}\n"]);
                    c
                }
                PackageManagerKind::Universal => return HashSet::new(),
            };
            runner::run_output(&mut cmd, None, Duration::from_secs(10))
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(|l| l.trim().to_string())
                        .collect::<HashSet<_>>()
                })
                .unwrap_or_default()
        });
        let h_flat = s.spawn(|| {
            if !distro.has_flatpak {
                return HashSet::new();
            }
            let mut cmd = Command::new("flatpak");
            cmd.args(["list", "--app", "--columns=application"]);
            runner::run_output(&mut cmd, None, Duration::from_secs(10))
                .ok()
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(|l| l.trim().to_string())
                        .collect::<HashSet<_>>()
                })
                .unwrap_or_default()
        });
        (
            h_sys.join().unwrap_or_default(),
            h_flat.join().unwrap_or_default(),
        )
    })
}

fn search_official_repo(
    pm: PackageManagerKind,
    query: &str,
    installed: &HashSet<String>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Vec<StorePackage> {
    let mut packages = Vec::new();
    match pm {
        PackageManagerKind::Pacman => {
            let mut cmd = Command::new("pacman");
            cmd.args(["-Ss", query]);
            let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(12)) else {
                return packages;
            };
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = text.lines().collect();
            let mut i = 0;
            while i < lines.len() && packages.len() < 16 {
                let header = lines[i].trim();
                if let Some((repo_pkg, rest)) = header.split_once(' ') {
                    if let Some((_, pkg_name)) = repo_pkg.split_once('/') {
                        let ver = rest.split_whitespace().next().map(str::to_string);
                        let summary = lines
                            .get(i + 1)
                            .map(|l| l.trim().to_string())
                            .unwrap_or_else(|| "Official Arch package".to_string());
                        packages.push(StorePackage {
                            id: format!("repo:{pkg_name}"),
                            name: pkg_name.to_string(),
                            summary,
                            icon_url: None,
                            version: ver,
                            source: StoreSource::Repo,
                            install_cmd: format!("pkexec pacman -S --noconfirm {pkg_name}"),
                            is_installed: installed.contains(pkg_name),
                            votes: None,
                            popularity: None,
                            out_of_date: false,
                        });
                        i += 2;
                        continue;
                    }
                }
                i += 1;
            }
        }
        PackageManagerKind::Apt => {
            let mut cmd = Command::new("apt-cache");
            cmd.args(["search", query]);
            if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(12)) {
                for line in String::from_utf8_lossy(&out.stdout).lines().take(18) {
                    if let Some((pkg, desc)) = line.split_once(" - ") {
                        let name = pkg.trim().to_string();
                        packages.push(StorePackage {
                            id: format!("repo:{name}"),
                            name: name.clone(),
                            summary: desc.trim().to_string(),
                            icon_url: None,
                            version: None,
                            source: StoreSource::Repo,
                            install_cmd: format!("pkexec apt-get install -y {name}"),
                            is_installed: installed.contains(&name),
                            votes: None,
                            popularity: None,
                            out_of_date: false,
                        });
                    }
                }
            }
        }
        PackageManagerKind::Dnf => {
            let mut cmd = Command::new("dnf");
            cmd.args(["search", "-q", query]);
            if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(15)) {
                for line in String::from_utf8_lossy(&out.stdout).lines().take(18) {
                    if let Some((pkg_arch, desc)) = line.split_once(" : ") {
                        let name = pkg_arch.split('.').next().unwrap_or(pkg_arch).trim().to_string();
                        packages.push(StorePackage {
                            id: format!("repo:{name}"),
                            name: name.clone(),
                            summary: desc.trim().to_string(),
                            icon_url: None,
                            version: None,
                            source: StoreSource::Repo,
                            install_cmd: format!("pkexec dnf install -y {name}"),
                            is_installed: installed.contains(&name),
                            votes: None,
                            popularity: None,
                            out_of_date: false,
                        });
                    }
                }
            }
        }
        PackageManagerKind::Zypper => {
            let mut cmd = Command::new("zypper");
            cmd.args(["--non-interactive", "se", query]);
            if let Ok(out) = runner::run_output(&mut cmd, cancel, Duration::from_secs(15)) {
                for line in String::from_utf8_lossy(&out.stdout).lines().take(24) {
                    let cols: Vec<&str> = line.split('|').map(str::trim).collect();
                    if cols.len() >= 4 && !cols[1].eq_ignore_ascii_case("name") {
                        let name = cols[1].to_string();
                        if name.is_empty() {
                            continue;
                        }
                        packages.push(StorePackage {
                            id: format!("repo:{name}"),
                            name: name.clone(),
                            summary: cols[2].to_string(),
                            icon_url: None,
                            version: None,
                            source: StoreSource::Repo,
                            install_cmd: format!("pkexec zypper --non-interactive install {name}"),
                            is_installed: installed.contains(&name),
                            votes: None,
                            popularity: None,
                            out_of_date: false,
                        });
                    }
                }
            }
        }
        PackageManagerKind::Universal => {}
    }
    packages
}

pub fn search_store(query: &str, cancel: Option<&Arc<AtomicBool>>) -> Vec<StorePackage> {
    let q = query.trim().to_string();
    if q.is_empty() {
        return get_featured_store_packages();
    }

    let distro = detect_distro();
    let allow_aur = distro.pm == PackageManagerKind::Pacman || !distro.aur_helpers.is_empty();

    let (installed_sys, installed_flat, repo_pkgs, aur_items, flatpak_rows, snap_rows) =
        thread::scope(|s| {
            let h_sets = s.spawn(query_installed_sets);
            let q_aur = q.clone();
            let h_aur = s.spawn(move || -> Vec<AurItem> {
                if !allow_aur {
                    return Vec::new();
                }
                let aur_url = format!("https://aur.archlinux.org/rpc/v5/search/{}", url_encode(&q_aur));
                let mut cmd = Command::new("curl");
                cmd.args(["-s", "--max-time", "6", &aur_url]);
                runner::run_output(&mut cmd, cancel, Duration::from_secs(10))
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| serde_json::from_slice::<AurResponse>(&o.stdout).ok())
                    .and_then(|r| r.results)
                    .unwrap_or_default()
            });
            let q_flat = q.clone();
            let h_flat = s.spawn(move || -> String {
                if !distro.has_flatpak {
                    return String::new();
                }
                let mut cmd = Command::new("flatpak");
                cmd.args(["search", &q_flat, "--columns=name,application,version,description"]);
                runner::run_output(&mut cmd, cancel, Duration::from_secs(15))
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default()
            });
            let q_snap = q.clone();
            let h_snap = s.spawn(move || -> String {
                if !distro.has_snap {
                    return String::new();
                }
                let mut cmd = Command::new("snap");
                cmd.args(["find", &q_snap]);
                runner::run_output(&mut cmd, cancel, Duration::from_secs(15))
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default()
            });

            let (sys, flat) = h_sets.join().unwrap_or_default();
            let repo = search_official_repo(distro.pm, &q, &sys, cancel);
            (
                sys,
                flat,
                repo,
                h_aur.join().unwrap_or_default(),
                h_flat.join().unwrap_or_default(),
                h_snap.join().unwrap_or_default(),
            )
        });

    let mut packages = repo_pkgs;

    for mut item in aur_items {
        item.num_votes = item.num_votes.or(Some(0));
        let is_installed = installed_sys.contains(&item.name);
        packages.push(StorePackage {
            id: format!("aur:{}", item.name),
            name: item.name.clone(),
            summary: item
                .description
                .unwrap_or_else(|| "Arch User Repository package".to_string()),
            icon_url: None,
            version: item.version,
            source: StoreSource::Aur,
            install_cmd: format!("yay -S --noconfirm {}", item.name),
            is_installed,
            votes: item.num_votes,
            popularity: item.popularity.map(|p| format!("{p:.2}")),
            out_of_date: item.out_of_date.is_some(),
        });
        if packages.len() >= 36 {
            break;
        }
    }

    for line in flatpak_rows.lines().take(14) {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 2 {
            let name = parts[0].trim();
            let app_id = parts[1].trim();
            if app_id.is_empty() {
                continue;
            }
            let version = parts
                .get(2)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let desc = parts
                .get(3)
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "Flathub application".to_string());
            let is_installed = installed_flat.contains(app_id);

            packages.push(StorePackage {
                id: format!("flatpak:{app_id}"),
                name: if name.is_empty() { app_id.to_string() } else { name.to_string() },
                summary: desc,
                icon_url: None,
                version,
                source: StoreSource::Flathub,
                install_cmd: format!("flatpak install -y flathub {app_id}"),
                is_installed,
                votes: None,
                popularity: None,
                out_of_date: false,
            });
        }
    }

    for line in snap_rows.lines().skip(1).take(10) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 5 {
            let name = cols[0].to_string();
            let version = Some(cols[1].to_string());
            let summary = cols[4..].join(" ");
            packages.push(StorePackage {
                id: format!("snap:{name}"),
                name: name.clone(),
                summary,
                icon_url: None,
                version,
                source: StoreSource::Snap,
                install_cmd: format!("pkexec snap install {name}"),
                is_installed: false,
                votes: None,
                popularity: None,
                out_of_date: false,
            });
        }
    }

    packages
}

pub fn fetch_aur_pkgbuild(pkg_name: &str, cancel: Option<&Arc<AtomicBool>>) -> Result<String, String> {
    let url = format!(
        "https://aur.archlinux.org/cgit/aur.git/plain/PKGBUILD?h={}",
        url_encode(pkg_name)
    );
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "12", &url]);
    let out = runner::run_output(&mut cmd, cancel, Duration::from_secs(15))?;
    if !out.status.success() {
        return Err(format!("Could not fetch PKGBUILD for '{pkg_name}'"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn featured_store_templates() -> Vec<StorePackage> {
    let distro = detect_distro();
    let allow_aur = distro.pm == PackageManagerKind::Pacman;
    let mut list = vec![
        StorePackage {
            id: "flatpak:md.obsidian.Obsidian".to_string(),
            name: "Obsidian".to_string(),
            summary: "Extensible markdown knowledge base and local personal wiki.".to_string(),
            icon_url: None,
            version: Some("latest".to_string()),
            source: StoreSource::Flathub,
            install_cmd: "flatpak install -y flathub md.obsidian.Obsidian".to_string(),
            is_installed: false,
            votes: None,
            popularity: None,
            out_of_date: false,
        },
        StorePackage {
            id: "flatpak:com.discordapp.Discord".to_string(),
            name: "Discord".to_string(),
            summary: "All-in-one voice and text chat for gamers and communities.".to_string(),
            icon_url: None,
            version: Some("latest".to_string()),
            source: StoreSource::Flathub,
            install_cmd: "flatpak install -y flathub com.discordapp.Discord".to_string(),
            is_installed: false,
            votes: None,
            popularity: None,
            out_of_date: false,
        },
        StorePackage {
            id: "flatpak:com.valvesoftware.Steam".to_string(),
            name: "Steam".to_string(),
            summary: "Digital software and video game distribution platform.".to_string(),
            icon_url: None,
            version: Some("latest".to_string()),
            source: StoreSource::Flathub,
            install_cmd: "flatpak install -y flathub com.valvesoftware.Steam".to_string(),
            is_installed: false,
            votes: None,
            popularity: None,
            out_of_date: false,
        },
        StorePackage {
            id: "flatpak:org.videolan.VLC".to_string(),
            name: "VLC Media Player".to_string(),
            summary: "Cross-platform multimedia player and framework for almost all codecs.".to_string(),
            icon_url: None,
            version: Some("latest".to_string()),
            source: StoreSource::Flathub,
            install_cmd: "flatpak install -y flathub org.videolan.VLC".to_string(),
            is_installed: false,
            votes: None,
            popularity: None,
            out_of_date: false,
        },
    ];

    if allow_aur {
        list.insert(
            0,
            StorePackage {
                id: "aur:visual-studio-code-bin".to_string(),
                name: "Visual Studio Code".to_string(),
                summary: "Code editing. Redefined. Official binary package from Microsoft.".to_string(),
                icon_url: None,
                version: Some("latest".to_string()),
                source: StoreSource::Aur,
                install_cmd: "yay -S --noconfirm visual-studio-code-bin".to_string(),
                is_installed: false,
                votes: Some(3200),
                popularity: Some("18.4".to_string()),
                out_of_date: false,
            },
        );
        list.push(StorePackage {
            id: "aur:spotify".to_string(),
            name: "Spotify".to_string(),
            summary: "Proprietary music streaming service client.".to_string(),
            icon_url: None,
            version: Some("latest".to_string()),
            source: StoreSource::Aur,
            install_cmd: "yay -S --noconfirm spotify".to_string(),
            is_installed: false,
            votes: Some(2500),
            popularity: Some("11.2".to_string()),
            out_of_date: false,
        });
    } else if distro.pm != PackageManagerKind::Universal {
        list.insert(
            0,
            StorePackage {
                id: "repo:htop".to_string(),
                name: "htop".to_string(),
                summary: "Interactive process viewer for Linux.".to_string(),
                icon_url: None,
                version: Some("repo".to_string()),
                source: StoreSource::Repo,
                install_cmd: "htop".to_string(),
                is_installed: false,
                votes: None,
                popularity: None,
                out_of_date: false,
            },
        );
    }

    list
}

pub fn get_featured_store_packages() -> Vec<StorePackage> {
    let (installed_sys, installed_flat) = query_installed_sets();
    let mut pkgs = featured_store_templates();
    for p in &mut pkgs {
        p.is_installed = match p.source {
            StoreSource::Repo => installed_sys.contains(p.id.strip_prefix("repo:").unwrap_or(&p.id)),
            StoreSource::Aur => installed_sys.contains(p.id.strip_prefix("aur:").unwrap_or(&p.id)),
            StoreSource::Flathub => installed_flat.contains(p.id.strip_prefix("flatpak:").unwrap_or(&p.id)),
            StoreSource::Snap | StoreSource::AppImageHub => false,
        };
    }
    pkgs
}

pub fn install_store_package_with_progress(
    pkg: &StorePackage,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_line: impl FnMut(&str),
) -> Result<(), String> {
    let distro = detect_distro();
    let prefs = db::load_ui_prefs();

    match pkg.source {
        StoreSource::Repo => {
            let pkg_name = pkg.id.strip_prefix("repo:").unwrap_or(&pkg.name);
            let mut cmd = Command::new("pkexec");
            match distro.pm {
                PackageManagerKind::Pacman => {
                    cmd.args(["pacman", "-S", "--noconfirm", pkg_name]);
                }
                PackageManagerKind::Apt => {
                    cmd.args(["apt-get", "install", "-y", pkg_name]);
                }
                PackageManagerKind::Dnf => {
                    cmd.args(["dnf", "install", "-y", pkg_name]);
                }
                PackageManagerKind::Zypper => {
                    cmd.args(["zypper", "--non-interactive", "install", pkg_name]);
                }
                PackageManagerKind::Universal => {
                    return Err("No native system package manager detected".to_string());
                }
            }
            runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(1800)), &mut on_line)
                .map_err(|e| format!("Repo install failed for '{pkg_name}': {e}"))
        }
        StoreSource::Flathub => {
            let app_id = pkg.id.strip_prefix("flatpak:").unwrap_or(&pkg.id);
            let mut cmd = Command::new("flatpak");
            cmd.args(["install", "-y", "flathub", app_id]);
            runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(900)), &mut on_line)
                .map_err(|e| format!("Flatpak install failed for '{app_id}': {e}"))
        }
        StoreSource::Snap => {
            let name = pkg.id.strip_prefix("snap:").unwrap_or(&pkg.name);
            let mut cmd = Command::new("pkexec");
            cmd.args(["snap", "install", name]);
            runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(900)), &mut on_line)
                .map_err(|e| format!("Snap install failed for '{name}': {e}"))
        }
        StoreSource::Aur => {
            let pkg_name = pkg.id.strip_prefix("aur:").unwrap_or(&pkg.id);
            let helper = distro
                .active_aur_helper(prefs.preferred_aur_helper.as_deref())
                .ok_or_else(|| "No AUR helper (yay/paru) installed".to_string())?;
            let mut cmd = Command::new(helper);
            if helper == "paru" {
                cmd.args(["-S", "--noconfirm", "--skipreview", "--sudo", "/usr/bin/pkexec", pkg_name]);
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
                    pkg_name,
                ]);
            }
            runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(1800)), &mut on_line)
                .map_err(|e| format!("AUR installation failed for '{pkg_name}': {e}"))
        }
        StoreSource::AppImageHub => {
            Err("Use Drop & Install repository installer for AppImage links".to_string())
        }
    }
}
