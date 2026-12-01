use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use chrono::Utc;
use walkdir::WalkDir;
use crate::catalog::desktop_parser::{generate_desktop_entry, parse_desktop_file};
use crate::db;
use crate::installer::{is_elf_executable, slugify};
use crate::models::{AppSource, FileKind, InstallCandidate, InstalledApp};
use crate::runner;

pub fn install(
    candidate: &InstallCandidate,
    cancel: Option<&Arc<AtomicBool>>,
    on_step: &mut dyn FnMut(&str),
) -> Result<InstalledApp, String> {
    db::ensure_directories().map_err(|e| e.to_string())?;

    let slug = slugify(&candidate.suggested_name);
    let app_dir = db::apps_dir().join(&slug);

    if app_dir.exists() {
        let _ = fs::remove_dir_all(&app_dir);
    }
    fs::create_dir_all(&app_dir).map_err(|e| format!("Failed to create app directory: {e}"))?;

    let temp_extract = app_dir.join(".extract");
    fs::create_dir_all(&temp_extract).map_err(|e| e.to_string())?;

    on_step("Extracting archive contents...");
    extract_archive(&candidate.source_path, &candidate.kind, &temp_extract, cancel)?;

    let extracted_root = resolve_extracted_root(&temp_extract);
    let content_dir = app_dir.join("content");
    fs::rename(&extracted_root, &content_dir)
        .map_err(|e| format!("Failed to organize extracted app: {e}"))?;
    let _ = fs::remove_dir_all(&temp_extract);

    on_step("Locating executable and desktop icon...");
    let (mut app_name, mut comment, icon_path, main_exec) = find_app_metadata(&content_dir, &slug)?;
    if app_name.is_empty() {
        app_name = candidate.suggested_name.clone();
    }
    if comment.is_empty() {
        comment = format!("{app_name} (Installed via InstallXS)");
    }

    if let Ok(meta) = fs::metadata(&main_exec) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = fs::set_permissions(&main_exec, perms);
    }

    let mut installed_files = Vec::new();
    for entry in WalkDir::new(&app_dir).into_iter().flatten() {
        if entry.file_type().is_file() {
            installed_files.push(entry.path().to_path_buf());
        }
    }

    on_step("Registering desktop entry...");
    let desktop_filename = format!("installxs-{slug}.desktop");
    let desktop_file_path = db::user_applications_dir().join(&desktop_filename);
    let desktop_content = generate_desktop_entry(
        &app_name,
        &main_exec,
        icon_path.as_deref(),
        Some(&comment),
        Some("Utility;Application;"),
    );

    fs::write(&desktop_file_path, desktop_content)
        .map_err(|e| format!("Failed to write desktop launcher: {e}"))?;
    installed_files.push(desktop_file_path.clone());

    let bin_link = db::bin_dir().join(&slug);
    let _ = fs::remove_file(&bin_link);
    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(&main_exec, &bin_link);
        if bin_link.exists() {
            installed_files.push(bin_link);
        }
    }

    let mut db_cmd = Command::new("update-desktop-database");
    db_cmd.arg(db::user_applications_dir());
    let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));

    let app = InstalledApp {
        id: format!("installxs:{slug}"),
        name: app_name,
        version: None,
        comment: Some(comment),
        source: AppSource::Tarball,
        exec: Some(main_exec.to_string_lossy().to_string()),
        icon: icon_path.map(|p| p.to_string_lossy().to_string()),
        desktop_file: Some(desktop_file_path),
        package_name: None,
        install_date: Some(Utc::now()),
        installed_size: Some(candidate.file_size),
        is_managed_by_installxs: true,
        install_path: Some(app_dir),
        installed_files,
    };

    db::add_or_update_app(app.clone()).map_err(|e| e.to_string())?;
    Ok(app)
}

fn extract_archive(
    source: &Path,
    kind: &FileKind,
    dest: &Path,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), String> {
    match kind {
        FileKind::Zip => {
            let file = fs::File::open(source).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
            archive.extract(dest).map_err(|e| format!("Failed to extract zip: {e}"))?;
            Ok(())
        }
        _ => {
            let mut cmd = Command::new("tar");
            cmd.args(["-xf", &source.to_string_lossy(), "-C", &dest.to_string_lossy()]);
            runner::run_streaming(&mut cmd, cancel, Some(Duration::from_secs(300)), &mut |_| {})
                .map_err(|e| format!("tar extraction failed: {e}"))
        }
    }
}

fn resolve_extracted_root(dir: &Path) -> PathBuf {
    if let Ok(entries) = fs::read_dir(dir) {
        let valid_entries: Vec<_> = entries.flatten().collect();
        if valid_entries.len() == 1 && valid_entries[0].file_type().map(|t| t.is_dir()).unwrap_or(false) {
            return valid_entries[0].path();
        }
    }
    dir.to_path_buf()
}

fn find_app_metadata(content_dir: &Path, slug: &str) -> Result<(String, String, Option<PathBuf>, PathBuf), String> {
    let mut detected_name = String::new();
    let mut detected_comment = String::new();
    let mut detected_icon: Option<PathBuf> = None;

    for entry in WalkDir::new(content_dir).max_depth(3).into_iter().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("desktop") {
            if let Some(parsed) = parse_desktop_file(path) {
                detected_name = parsed.name;
                detected_comment = parsed.comment.unwrap_or_default();
                if let Some(ref icon) = parsed.icon {
                    let icon_cand = content_dir.join(icon);
                    if icon_cand.exists() {
                        detected_icon = Some(icon_cand);
                    }
                }
                break;
            }
        }
    }

    if detected_icon.is_none() {
        for entry in WalkDir::new(content_dir).max_depth(4).into_iter().flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if ext == "png" || ext == "svg" {
                detected_icon = Some(path.to_path_buf());
                break;
            }
        }
    }

    let mut candidates: Vec<(i32, PathBuf)> = Vec::new();
    for entry in WalkDir::new(content_dir).max_depth(3).into_iter().flatten() {
        let path = entry.path();
        if entry.file_type().is_file() {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let is_elf = is_elf_executable(path);
            let is_exec_mode = fs::metadata(path).map(|m| (m.permissions().mode() & 0o111) != 0).unwrap_or(false);

            if is_elf || is_exec_mode {
                let mut score = if is_elf { 100 } else { 0 };
                if file_name.eq_ignore_ascii_case(slug) {
                    score += 200;
                } else if file_name.to_lowercase().contains(slug) {
                    score += 50;
                }
                score -= (entry.depth() as i32) * 10;
                candidates.push((score, path.to_path_buf()));
            }
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    let main_exec = candidates
        .into_iter()
        .next()
        .map(|(_, p)| p)
        .ok_or_else(|| "Could not locate main executable inside extracted files".to_string())?;

    Ok((detected_name, detected_comment, detected_icon, main_exec))
}
