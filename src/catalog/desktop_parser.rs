use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct ParsedDesktopEntry {
    pub name: String,
    pub exec: Option<String>,
    pub icon: Option<String>,
    pub comment: Option<String>,
    pub no_display: bool,
    pub categories: Vec<String>,
    pub terminal: bool,
    pub path: PathBuf,
    pub version: Option<String>,
}

pub fn parse_desktop_file(path: &Path) -> Option<ParsedDesktopEntry> {
    let content = fs::read_to_string(path).ok()?;
    let mut in_desktop_entry = false;
    let mut fields: HashMap<String, String> = HashMap::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }

        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = &trimmed[1..trimmed.len() - 1];
            in_desktop_entry = section == "Desktop Entry";
            continue;
        }

        if in_desktop_entry {
            if let Some((key, val)) = trimmed.split_once('=') {
                let key = key.trim();
                let val = val.trim();
                // Store primary locale or raw key
                if !key.contains('[') {
                    fields.insert(key.to_string(), val.to_string());
                } else if key.starts_with("Name[") && !fields.contains_key("Name") {
                    fields.insert("Name".to_string(), val.to_string());
                }
            }
        }
    }

    let name = fields.get("Name")?.to_string();
    let no_display = fields.get("NoDisplay").map(|v| v.eq_ignore_ascii_case("true")).unwrap_or(false);
    let exec = fields.get("Exec").cloned();
    let icon = fields.get("Icon").cloned();
    let comment = fields.get("Comment").cloned();
    let terminal = fields.get("Terminal").map(|v| v.eq_ignore_ascii_case("true")).unwrap_or(false);
    let categories = fields.get("Categories")
        .map(|c| c.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    let version = fields.get("X-AppImage-Version")
        .cloned()
        .or_else(|| {
            fields.get("Version")
                .filter(|v| v.as_str() != "1.0" && v.as_str() != "1.1" && v.as_str() != "1.5")
                .cloned()
        });

    Some(ParsedDesktopEntry {
        name,
        exec,
        icon,
        comment,
        no_display,
        categories,
        terminal,
        path: path.to_path_buf(),
        version,
    })
}

pub fn generate_desktop_entry(
    name: &str,
    exec_path: &Path,
    icon_path: Option<&Path>,
    comment: Option<&str>,
    categories: Option<&str>,
) -> String {
    let icon_str = icon_path
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "application-x-executable".to_string());
    
    let exec_str = exec_path.to_string_lossy();
    let comment_str = comment.unwrap_or("Installed via InstallXS");
    let cat_str = categories.unwrap_or("Utility;Application;");

    format!(
r#"[Desktop Entry]
Type=Application
Version=1.0
Name={name}
Comment={comment_str}
Exec="{exec_str}" %U
Icon={icon_str}
Terminal=false
Categories={cat_str}
StartupNotify=true
X-Installed-By=InstallXS
"#
    )
}

pub fn update_desktop_launch_options(
    source_desktop: &Path,
    new_name: &str,
    new_exec: &str,
) -> Result<PathBuf, String> {
    use crate::db;
    use crate::runner;
    use std::process::Command;
    use std::time::Duration;

    let raw = fs::read_to_string(source_desktop)
        .map_err(|e| format!("Failed to read desktop entry: {e}"))?;

    db::ensure_directories().map_err(|e| e.to_string())?;
    let user_dir = db::user_applications_dir();
    let dest_path = if source_desktop.starts_with(&user_dir) {
        source_desktop.to_path_buf()
    } else {
        let fname = source_desktop
            .file_name()
            .ok_or_else(|| "Invalid desktop entry filename".to_string())?;
        user_dir.join(fname)
    };

    let clean_name = new_name.trim();
    let clean_exec = new_exec.trim();
    let mut lines_out = Vec::new();
    let mut in_entry = false;
    let mut wrote_name = false;
    let mut wrote_exec = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_entry {
                if !wrote_name && !clean_name.is_empty() {
                    lines_out.push(format!("Name={clean_name}"));
                    wrote_name = true;
                }
                if !wrote_exec && !clean_exec.is_empty() {
                    lines_out.push(format!("Exec={clean_exec}"));
                    wrote_exec = true;
                }
            }
            in_entry = trimmed == "[Desktop Entry]";
            lines_out.push(line.to_string());
            continue;
        }
        if in_entry {
            if trimmed.starts_with("Name=") && !clean_name.is_empty() {
                lines_out.push(format!("Name={clean_name}"));
                wrote_name = true;
                continue;
            }
            if trimmed.starts_with("Exec=") && !clean_exec.is_empty() {
                lines_out.push(format!("Exec={clean_exec}"));
                wrote_exec = true;
                continue;
            }
        }
        lines_out.push(line.to_string());
    }
    if in_entry {
        if !wrote_name && !clean_name.is_empty() {
            lines_out.push(format!("Name={clean_name}"));
        }
        if !wrote_exec && !clean_exec.is_empty() {
            lines_out.push(format!("Exec={clean_exec}"));
        }
    }

    fs::write(&dest_path, lines_out.join("\n") + "\n")
        .map_err(|e| format!("Failed to save desktop override: {e}"))?;

    let mut db_cmd = Command::new("update-desktop-database");
    db_cmd.arg(&user_dir);
    let _ = runner::run_output(&mut db_cmd, None, Duration::from_secs(10));

    Ok(dest_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_name_and_exec_inside_user_desktop_entry() {
        let path = std::env::temp_dir().join("installxs_test_edit_desktop.desktop");
        fs::write(
            &path,
            "[Desktop Entry]\nType=Application\nName=OldName\nExec=/usr/bin/foo %U\n\n[Desktop Action New]\nName=New\nExec=/usr/bin/foo --new\n",
        )
        .unwrap();
        let saved = update_desktop_launch_options(&path, "My App", "/usr/bin/foo --ozone-platform-hint=auto %U")
            .unwrap();
        let edited = fs::read_to_string(&saved).unwrap();
        assert!(edited.contains("Name=My App"));
        assert!(edited.contains("Exec=/usr/bin/foo --ozone-platform-hint=auto %U"));
        assert!(edited.contains("Exec=/usr/bin/foo --new"));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&saved);
    }

    #[test]
    fn parses_appimage_version_and_ignores_spec_version() {
        let path = std::env::temp_dir().join("installxs_test_desktop_entry.desktop");
        let content = "[Desktop Entry]\nType=Application\nVersion=1.0\nX-AppImage-Version=0.22.2.1\nName=Helium\nExec=helium %U\n";
        fs::write(&path, content).unwrap();
        let parsed = parse_desktop_file(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(parsed.name, "Helium");
        assert_eq!(parsed.version.as_deref(), Some("0.22.2.1"));
        assert!(!parsed.no_display);
    }
}
