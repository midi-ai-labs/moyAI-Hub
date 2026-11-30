//! Steps the Windows Installer package (installer/Package.wxs) runs with this
//! executable, and the one-time cleanup of the script-based installation it
//! replaces.
//!
//! The legacy cleanup (`migrate_legacy_machine_install`,
//! `remove_legacy_user_shortcut`) exists only for machines that still carry the
//! script-based Setup. Retire it together with that Setup (REC-WINDOWS-INSTALLER-01,
//! stage 5) once supported upgrades no longer start from a script-based version.
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

/// Files the MSI places itself. The legacy record also lists them, but by the
/// time the cleanup runs the MSI has already replaced them, so they are kept.
const MSI_FILES: [&str; 5] = [
    "moyai-hub.exe",
    "moyai-cleanup-hub.exe",
    "web-management.json",
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
];
const LEGACY_RECORD: &str = "machine-component.json";
const LEGACY_SHORTCUT: &str = "moyAI Team Management.lnk";

#[derive(Debug, Default, PartialEq)]
pub struct LegacyCleanup {
    pub removed: Vec<String>,
    /// Listed files whose content changed since the script installed them.
    pub kept: Vec<String>,
}

fn relative_file(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    let mut parts = path.components();
    let normal = parts.all(|part| matches!(part, Component::Normal(_)));
    (normal && !path.as_os_str().is_empty() && !path.to_string_lossy().contains(':'))
        .then(|| path.to_path_buf())
}

fn same_directory(a: &Path, b: &Path) -> bool {
    let normalize = |path: &Path| {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_start_matches("\\\\?\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    normalize(a) == normalize(b)
}

/// Remove what the script-based Setup placed in `root` and the MSI does not
/// replace: its scripts, documents and records. Only files whose SHA-256 still
/// matches the Setup's record are removed. Anything changed stays, together
/// with the record, so nothing of unknown ownership is deleted.
pub fn migrate_legacy_machine_install(root: &Path) -> Result<LegacyCleanup, String> {
    let record_path = root.join(LEGACY_RECORD);
    let bytes = match std::fs::read(&record_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LegacyCleanup::default());
        }
        Err(error) => return Err(format!("旧方式の導入記録を読み取れません: {error}")),
    };
    let record: serde_json::Value =
        serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
            .map_err(|_| "旧方式の導入記録の形式を確認できません。")?;
    let install_root = record["install_root"].as_str().unwrap_or_default();
    if record["schema"] != 1
        || record["product"] != "moyai-machine-component"
        || record["component"] != "Hub"
        || !same_directory(Path::new(install_root), root)
    {
        return Err("旧方式の導入記録がこの導入先のHubのものではありません。".into());
    }
    let files = record["files"]
        .as_array()
        .ok_or("旧方式の導入記録にファイルの一覧がありません。")?;
    let mut cleanup = LegacyCleanup::default();
    let mut directories = Vec::new();
    for file in files {
        let (Some(path), Some(expected)) = (file["path"].as_str(), file["sha256"].as_str()) else {
            return Err("旧方式の導入記録のファイルの形式を確認できません。".into());
        };
        let relative = relative_file(path).ok_or("旧方式の導入記録に不正なパスがあります。")?;
        if MSI_FILES
            .iter()
            .any(|owned| owned.eq_ignore_ascii_case(path))
        {
            continue;
        }
        let target = root.join(&relative);
        let body = match std::fs::read(&target) {
            Ok(body) => body,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("旧方式のファイルを確認できません: {path}: {error}")),
        };
        if !format!("{:x}", Sha256::digest(&body)).eq_ignore_ascii_case(expected) {
            cleanup.kept.push(path.to_owned());
            continue;
        }
        std::fs::remove_file(&target)
            .map_err(|error| format!("旧方式のファイルを削除できません: {path}: {error}"))?;
        cleanup.removed.push(path.to_owned());
        let mut parent = relative.parent();
        while let Some(directory) = parent.filter(|p| !p.as_os_str().is_empty()) {
            directories.push(root.join(directory));
            parent = directory.parent();
        }
    }
    // Deepest first; a directory that still holds anything stays.
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    directories.dedup();
    for directory in directories {
        let _ = std::fs::remove_dir(directory);
    }
    if cleanup.kept.is_empty() {
        std::fs::remove_file(&record_path)
            .map_err(|error| format!("旧方式の導入記録を削除できません: {error}"))?;
    }
    Ok(cleanup)
}

fn legacy_shortcut(programs: &Path) -> Option<PathBuf> {
    let path = programs.join("moyAI").join(LEGACY_SHORTCUT);
    let body = std::fs::read(&path).ok()?;
    // The script-based Setup created this per-user shortcut to start Hub
    // through PowerShell. The MSI's shortcut is per-machine and never matches.
    let utf16 =
        |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let contains = |needle: &[u8]| body.windows(needle.len()).any(|window| window == needle);
    (contains(&utf16("Setup-Hub.ps1")) && contains(&utf16("-LaunchOnly"))).then_some(path)
}

/// Remove this Windows user's Start menu shortcut from the script-based Setup.
/// It starts Hub through a script that the MSI removed.
pub fn remove_legacy_user_shortcut() -> Result<bool, String> {
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return Ok(false);
    };
    let programs = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs");
    remove_legacy_shortcut_in(&programs)
}

fn remove_legacy_shortcut_in(programs: &Path) -> Result<bool, String> {
    let Some(path) = legacy_shortcut(programs) else {
        return Ok(false);
    };
    std::fs::remove_file(&path)
        .map_err(|error| format!("以前のショートカットを削除できません: {error}"))?;
    let _ = std::fs::remove_dir(programs.join("moyAI"));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(body: &[u8]) -> String {
        format!("{:x}", Sha256::digest(body))
    }

    fn legacy_root(entries: &[(&str, &[u8], &[u8])]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Hub");
        std::fs::create_dir_all(&root).unwrap();
        let mut files = Vec::new();
        for (path, recorded, actual) in entries {
            let target = root.join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, actual).unwrap();
            files.push(serde_json::json!({"path": path, "sha256": sha(recorded)}));
        }
        let record = serde_json::json!({"schema":1,"product":"moyai-machine-component","component":"Hub",
            "install_root": root.to_string_lossy(), "files": files});
        std::fs::write(
            root.join(LEGACY_RECORD),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        (dir, root)
    }

    #[test]
    fn legacy_cleanup_removes_only_unchanged_setup_files_and_keeps_msi_files() {
        let (_dir, root) = legacy_root(&[
            ("scripts/Setup-Hub.ps1", b"setup", b"setup"),
            ("docs/release/v1.1.1.md", b"notes", b"notes"),
            ("Start-Hub.cmd", b"start", b"start"),
            ("moyai-hub.exe", b"old", b"new from msi"),
            ("README.md", b"readme", b"edited by someone"),
        ]);
        std::fs::write(root.join("docs/mine.txt"), b"not recorded").unwrap();
        let cleanup = migrate_legacy_machine_install(&root).unwrap();
        assert_eq!(
            cleanup.removed,
            [
                "scripts/Setup-Hub.ps1",
                "docs/release/v1.1.1.md",
                "Start-Hub.cmd"
            ]
        );
        assert_eq!(cleanup.kept, ["README.md"]);
        assert!(!root.join("scripts").exists());
        assert!(!root.join("docs/release").exists());
        assert!(root.join("docs/mine.txt").exists());
        assert_eq!(
            std::fs::read(root.join("moyai-hub.exe")).unwrap(),
            b"new from msi"
        );
        // A retained file keeps the record, so its ownership stays explainable.
        assert!(root.join(LEGACY_RECORD).exists());
    }

    #[test]
    fn legacy_cleanup_removes_the_record_when_everything_matched() {
        let (_dir, root) = legacy_root(&[("Stop-Hub.cmd", b"stop", b"stop")]);
        let cleanup = migrate_legacy_machine_install(&root).unwrap();
        assert_eq!(cleanup.removed, ["Stop-Hub.cmd"]);
        assert!(!root.join(LEGACY_RECORD).exists());
        // Without a record there is nothing to do; a second run is a no-op.
        assert_eq!(
            migrate_legacy_machine_install(&root).unwrap(),
            LegacyCleanup::default()
        );
    }

    #[test]
    fn legacy_cleanup_refuses_another_root_and_escaping_paths() {
        let (_dir, root) = legacy_root(&[("Stop-Hub.cmd", b"stop", b"stop")]);
        let elsewhere = root.parent().unwrap().join("Other");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::copy(root.join(LEGACY_RECORD), elsewhere.join(LEGACY_RECORD)).unwrap();
        assert!(migrate_legacy_machine_install(&elsewhere).is_err());

        let (_dir, root) = legacy_root(&[("../outside.txt", b"x", b"x")]);
        assert!(migrate_legacy_machine_install(&root).is_err());
        assert!(root.join("../outside.txt").exists());
    }

    #[test]
    fn only_the_script_launch_shortcut_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("moyAI");
        std::fs::create_dir_all(&folder).unwrap();
        let utf16 =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let shortcut = folder.join(LEGACY_SHORTCUT);
        std::fs::write(&shortcut, utf16("moyai-hub.exe --launch")).unwrap();
        assert!(!remove_legacy_shortcut_in(dir.path()).unwrap());
        assert!(shortcut.exists());

        let mut legacy = utf16(r"C:\Program Files\moyAI\Hub\scripts\Setup-Hub.ps1");
        legacy.extend(utf16(" -LaunchOnly"));
        std::fs::write(&shortcut, legacy).unwrap();
        std::fs::write(folder.join("moyAI.lnk"), b"desktop").unwrap();
        assert!(remove_legacy_shortcut_in(dir.path()).unwrap());
        assert!(!shortcut.exists());
        assert!(folder.join("moyAI.lnk").exists());
    }
}
