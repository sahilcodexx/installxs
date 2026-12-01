pub mod appimage;
pub mod tarball;
pub mod deb;
pub mod uninstaller;

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use crate::models::{FileKind, InstallCandidate, InstalledApp};

pub fn detect_candidate(path: &Path) -> Result<InstallCandidate, String> {
    if !path.exists() {
        return Err(format!("File does not exist: {:?}", path));
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Invalid file name".to_string())?
        .to_string();

    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let file_size = meta.len();

    let lower = file_name.to_lowercase();
    let kind = if lower.ends_with(".appimage") {
        FileKind::AppImage
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        FileKind::TarGz
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        FileKind::TarXz
    } else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        FileKind::TarBz2
    } else if lower.ends_with(".zip") {
        FileKind::Zip
    } else if lower.ends_with(".deb") {
        FileKind::Deb
    } else if lower.ends_with(".rpm") {
        FileKind::Rpm
    } else if lower.ends_with(".pkg.tar.zst") || lower.ends_with(".pkg.tar.xz") {
        FileKind::ArchPkg
    } else if lower.ends_with(".desktop") {
        FileKind::DesktopFile
    } else if is_elf_executable(path) {
        FileKind::ExecutableBinary
    } else {
        FileKind::Unknown
    };

    if kind == FileKind::Unknown {
        return Err(format!(
            "Unsupported format '{}'. Supported: .AppImage, .tar.gz, .tar.xz, .zip, .deb, .rpm, .pkg.tar.zst, binary",
            file_name
        ));
    }

    Ok(InstallCandidate {
        source_path: path.to_path_buf(),
        file_name: file_name.clone(),
        file_size,
        kind,
        suggested_name: sanitize_app_name(&file_name),
    })
}

pub fn is_elf_executable(path: &Path) -> bool {
    use std::io::Read;
    if let Ok(mut file) = fs::File::open(path) {
        let mut magic = [0u8; 4];
        if file.read_exact(&mut magic).is_ok() {
            return magic == [0x7f, b'E', b'L', b'F'];
        }
    }
    false
}

pub fn sanitize_app_name(file_name: &str) -> String {
    let mut name = file_name.to_string();
    let extensions = [
        ".appimage", ".tar.gz", ".tar.xz", ".tar.bz2", ".tgz", ".txz",
        ".zip", ".deb", ".rpm", ".pkg.tar.zst", ".pkg.tar.xz", ".bin", ".desktop",
    ];

    for ext in extensions {
        if name.to_lowercase().ends_with(ext) {
            name = name[..name.len() - ext.len()].to_string();
            break;
        }
    }

    let suffixes = ["-x86_64", "_x86_64", "-amd64", "_amd64", "-linux", "_linux", "-x64", "_x64"];
    for suf in suffixes {
        if name.to_lowercase().ends_with(suf) {
            name = name[..name.len() - suf.len()].to_string();
        }
    }

    name.replace(['-', '_'], " ").trim().to_string()
}

pub fn install_candidate_with_progress(
    candidate: &InstallCandidate,
    cancel: Option<&Arc<AtomicBool>>,
    mut on_step: impl FnMut(&str),
) -> Result<InstalledApp, String> {
    match candidate.kind {
        FileKind::AppImage => appimage::install(candidate, cancel, &mut on_step),
        FileKind::TarGz | FileKind::TarXz | FileKind::TarBz2 | FileKind::Zip => {
            tarball::install(candidate, cancel, &mut on_step)
        }
        FileKind::Deb => {
            if crate::distro::detect_distro().pm == crate::distro::PackageManagerKind::Apt {
                install_native_system_package(
                    candidate,
                    cancel,
                    &mut on_step,
                    crate::distro::PackageManagerKind::Apt,
                )
            } else {
                deb::install(candidate, cancel, &mut on_step)
            }
        }
        FileKind::Rpm => install_native_system_package(
            candidate,
            cancel,
            &mut on_step,
            crate::distro::detect_distro().pm,
        ),
        FileKind::ExecutableBinary => {
            on_step("Installing binary and launcher...");
            install_single_binary(candidate)
        }
        FileKind::DesktopFile => {
            on_step("Registering desktop entry...");
            install_single_desktop(candidate)
        }
        FileKind::ArchPkg => install_native_system_package(
            candidate,
            cancel,
            &mut on_step,
            crate::distro::PackageManagerKind::Pacman,
        ),
        FileKind::Unknown => Err("Unknown or unsupported file format".to_string()),
    }
}

fn install_native_system_package(
    candidate: &InstallCandidate,
    cancel: Option<&Arc<AtomicBool>>,
    on_step: &mut dyn FnMut(&str),
    pm: crate::distro::PackageManagerKind,
) -> Result<InstalledApp, String> {
    use chrono::Utc;
    use std::process::Command;
    use std::time::Duration;
    use crate::distro::PackageManagerKind;
    use crate::runner;

    let path_str = candidate.source_path.to_string_lossy().to_string();
    let mut cmd = Command::new("pkexec");
    match (&candidate.kind, pm) {
        (FileKind::ArchPkg, _) => {
            if !crate::distro::command_exists("pacman") {
                return Err("Cannot install .pkg.tar.zst: pacman is not installed on this distro".to_string());
            }
            on_step("Installing local Arch package via pacman -U...");
            cmd.args(["pacman", "-U", "--noconfirm", &path_str]);
        }
        (FileKind::Deb, PackageManagerKind::Apt) => {
            on_step("Installing .deb package via apt-get...");
            cmd.args(["apt-get", "install", "-y", &path_str]);
        }
        (FileKind::Rpm, PackageManagerKind::Dnf) => {
            on_step("Installing .rpm package via dnf...");
            cmd.args(["dnf", "install", "-y", &path_str]);
        }
        (FileKind::Rpm, PackageManagerKind::Zypper) => {
            on_step("Installing .rpm package via zypper...");
            cmd.args(["zypper", "--non-interactive", "install", &path_str]);
        }
        (FileKind::Rpm, _) => {
            return Err("No RPM package manager (dnf/zypper) available on this distro".to_string());
        }
        _ => return Err("Unsupported native package install combination".to_string()),
    }

    runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(600)), &mut |_| {})?;

    Ok(InstalledApp {
        id: format!("native:{}", slugify(&candidate.suggested_name)),
        name: candidate.suggested_name.clone(),
        version: None,
        comment: Some(format!("Installed via {}", pm.label())),
        source: pm.system_source(),
        exec: None,
        icon: None,
        desktop_file: None,
        package_name: None,
        install_date: Some(Utc::now()),
        installed_size: Some(candidate.file_size),
        is_managed_by_installxs: false,
        install_path: None,
        installed_files: Vec::new(),
    })
}

fn install_single_binary(candidate: &InstallCandidate) -> Result<InstalledApp, String> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::Duration;
    use chrono::Utc;
    use crate::catalog::desktop_parser::generate_desktop_entry;
    use crate::db;
    use crate::runner;

    db::ensure_directories().map_err(|e| e.to_string())?;
    let slug = slugify(&candidate.suggested_name);
    let target_bin = db::bin_dir().join(&slug);

    fs::copy(&candidate.source_path, &target_bin).map_err(|e| e.to_string())?;
    let mut perms = fs::metadata(&target_bin).map_err(|e| e.to_string())?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&target_bin, perms).map_err(|e| e.to_string())?;

    let desktop_path = db::user_applications_dir().join(format!("installxs-{}.desktop", &slug));
    let desktop_content = generate_desktop_entry(
        &candidate.suggested_name,
        &target_bin,
        None,
        Some("Installed binary via InstallXS"),
        Some("Utility;Application;"),
    );
    fs::write(&desktop_path, desktop_content).map_err(|e| e.to_string())?;

    let mut db_cmd = Command::new("update-desktop-database");
    db_cmd.arg(db::user_applications_dir());
    let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));

    let app = InstalledApp {
        id: format!("installxs:{}", slug),
        name: candidate.suggested_name.clone(),
        version: None,
        comment: Some("Standalone binary installed via InstallXS".to_string()),
        source: crate::models::AppSource::InstallXs,
        exec: Some(target_bin.to_string_lossy().to_string()),
        icon: None,
        desktop_file: Some(desktop_path.clone()),
        package_name: None,
        install_date: Some(Utc::now()),
        installed_size: Some(candidate.file_size),
        is_managed_by_installxs: true,
        install_path: None,
        installed_files: vec![target_bin, desktop_path],
    };

    db::add_or_update_app(app.clone()).map_err(|e| e.to_string())?;
    Ok(app)
}

fn install_single_desktop(candidate: &InstallCandidate) -> Result<InstalledApp, String> {
    use chrono::Utc;
    use crate::catalog::desktop_parser::parse_desktop_file;
    use crate::db;

    db::ensure_directories().map_err(|e| e.to_string())?;
    let slug = slugify(&candidate.suggested_name);
    let target_desktop = db::user_applications_dir().join(format!("installxs-{}.desktop", &slug));

    fs::copy(&candidate.source_path, &target_desktop).map_err(|e| e.to_string())?;
    let parsed = parse_desktop_file(&target_desktop);

    let app = InstalledApp {
        id: format!("installxs:{}", slug),
        name: parsed.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| candidate.suggested_name.clone()),
        version: parsed.as_ref().and_then(|p| p.version.clone()),
        comment: parsed.as_ref().and_then(|p| p.comment.clone()),
        source: crate::models::AppSource::InstallXs,
        exec: parsed.as_ref().and_then(|p| p.exec.clone()),
        icon: parsed.as_ref().and_then(|p| p.icon.clone()),
        desktop_file: Some(target_desktop.clone()),
        package_name: None,
        install_date: Some(Utc::now()),
        installed_size: Some(candidate.file_size),
        is_managed_by_installxs: true,
        install_path: None,
        installed_files: vec![target_desktop],
    };

    db::add_or_update_app(app.clone()).map_err(|e| e.to_string())?;
    Ok(app)
}

pub fn slugify(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

pub fn scan_downloaded_packages() -> Vec<InstallCandidate> {
    let mut candidates = Vec::new();
    let Some(home) = dirs::home_dir() else { return candidates; };
    let downloads = home.join("Downloads");
    if !downloads.is_dir() { return candidates; }

    let extensions = [
        ".appimage", ".tar.gz", ".tar.xz", ".tar.bz2", ".tgz", ".txz",
        ".zip", ".deb", ".rpm", ".pkg.tar.zst", ".pkg.tar.xz",
    ];

    if let Ok(entries) = fs::read_dir(&downloads) {
        let mut files: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|name| {
                        let lower = name.to_lowercase();
                        extensions.iter().any(|ext| lower.ends_with(ext))
                    })
                    .unwrap_or(false)
            })
            .collect();

        files.sort_by(|a, b| {
            let meta_a = a.metadata().and_then(|m| m.modified()).ok();
            let meta_b = b.metadata().and_then(|m| m.modified()).ok();
            meta_b.cmp(&meta_a)
        });

        for path in files.into_iter().take(24) {
            if let Ok(cand) = detect_candidate(&path) {
                candidates.push(cand);
            }
        }
    }

    candidates
}
