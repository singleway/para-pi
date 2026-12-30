//! Project file mutations through the workspace owner.

mod mutation;

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use work_node_api::api::{
    PROJECT_FILE_UPLOAD_MAX_BYTES, PROJECT_TEXT_MAX_BYTES, ProjectFileSave, ProjectFileUpload,
};

use super::{
    LocalError, LocalWorkspace, WorkspaceError,
    directory::browsable,
    resources::{conflict, digest, invalid, plain_directory},
};

// Serialize project file writes and revision checks through this owner.
static FILE_WRITES: Mutex<()> = Mutex::new(());

impl LocalWorkspace {
    pub async fn save_project_file(
        &self,
        project_id: &str,
        request: ProjectFileSave,
    ) -> Result<(), WorkspaceError> {
        let root = self.project_root(project_id)?;
        tokio::task::spawn_blocking(move || save(&root, &request))
            .await
            .map_err(|_| invalid("project file save worker failed"))?
    }

    pub async fn upload_project_file(
        &self,
        project_id: &str,
        request: ProjectFileUpload,
    ) -> Result<(), WorkspaceError> {
        let root = self.project_root(project_id)?;
        tokio::task::spawn_blocking(move || upload(&root, &request))
            .await
            .map_err(|_| invalid("project file upload worker failed"))?
    }
}

fn read(file: File) -> Result<Vec<u8>, WorkspaceError> {
    let mut bytes = Vec::new();
    file.take(PROJECT_TEXT_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(LocalError::from)?;
    if bytes.len() > PROJECT_TEXT_MAX_BYTES
        || bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err()
    {
        return Err(invalid(
            "project editing requires a UTF-8 text file up to 1 MiB",
        ));
    }
    Ok(bytes)
}

fn open_existing(path: &Path) -> Result<File, WorkspaceError> {
    open_regular_file(path, true)
}

fn regular_metadata(path: &Path) -> Result<fs::Metadata, WorkspaceError> {
    let metadata = fs::symlink_metadata(path).map_err(missing_file)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid("project file reparse point rejected"));
        }
    }
    if !metadata.is_file() {
        return Err(invalid(
            "project operation requires an existing regular file",
        ));
    }
    Ok(metadata)
}

pub(super) fn open_regular_file(path: &Path, writable: bool) -> Result<File, WorkspaceError> {
    plain_directory(parent(path)?, false)?;
    regular_metadata(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(writable);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(missing_file)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if file.metadata().map_err(LocalError::from)?.file_attributes() & 0x400 != 0 {
            return Err(invalid("project file reparse point rejected"));
        }
    }
    if !file.metadata().map_err(LocalError::from)?.is_file() {
        return Err(invalid(
            "project operation requires an existing regular file",
        ));
    }
    Ok(file)
}

fn parent(path: &Path) -> Result<&Path, WorkspaceError> {
    path.parent()
        .ok_or_else(|| invalid("missing project file directory"))
}

fn valid_revision(revision: &str) -> bool {
    revision.len() == 64
        && revision
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn project_path(root: &Path, path: &str) -> Result<PathBuf, WorkspaceError> {
    let relative = Path::new(path);
    if path.len() > 4096
        || path.contains(['\\', ':'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || !browsable(relative)
    {
        return Err(invalid("expected a browsable project-relative path"));
    }
    #[cfg(windows)]
    if path.split('/').any(|part| part.ends_with(['.', ' '])) {
        return Err(invalid(
            "project path components cannot end with dots or spaces",
        ));
    }
    plain_directory(root, false)?;
    Ok(root.join(relative))
}

fn missing_file(error: io::Error) -> LocalError {
    if error.kind() == io::ErrorKind::NotFound {
        LocalError::NotFound("project file".into())
    } else {
        error.into()
    }
}

fn save(root: &Path, request: &ProjectFileSave) -> Result<(), WorkspaceError> {
    let content = request.content.as_bytes();
    if content.len() > PROJECT_TEXT_MAX_BYTES || content.contains(&0) {
        return Err(invalid(
            "project editing requires a UTF-8 text file up to 1 MiB",
        ));
    }
    if !valid_revision(&request.expected_sha256) {
        return Err(invalid("invalid project file revision"));
    }

    let _write = FILE_WRITES.lock().map_err(|_| LocalError::Poisoned)?;
    let path = project_path(root, &request.path)?;
    let file = open_existing(&path)?;
    let metadata = file.metadata().map_err(LocalError::from)?;
    let before = read(file)?;
    if before == content {
        return Ok(());
    }
    let changed = || conflict("project file changed on disk");
    if digest(&before) != request.expected_sha256 {
        return Err(changed());
    }

    let mut stage = tempfile::Builder::new()
        .prefix(".rpi-work-save-")
        .tempfile_in(path.parent().expect("validated project file parent"))
        .map_err(LocalError::from)?;
    stage.write_all(content).map_err(LocalError::from)?;
    stage
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(LocalError::from)?;
    stage.as_file().sync_all().map_err(LocalError::from)?;
    // Detect other editors and agents that wrote while the replacement was staged.
    if read(open_existing(&path)?)? != before {
        return Err(changed());
    }
    stage
        .persist(&path)
        .map_err(|error| LocalError::from(error.error))?;
    Ok(())
}

fn upload(root: &Path, request: &ProjectFileUpload) -> Result<(), WorkspaceError> {
    if request.bytes.len() > PROJECT_FILE_UPLOAD_MAX_BYTES {
        return Err(invalid("project upload exceeds 4 MiB"));
    }
    let _write = FILE_WRITES.lock().map_err(|_| LocalError::Poisoned)?;
    let path = project_path(root, &request.path)?;
    let parent = path
        .parent()
        .ok_or_else(|| invalid("missing project file directory"))?;
    plain_directory(parent, false)?;
    let mut stage = tempfile::Builder::new()
        .prefix(".rpi-work-upload-")
        .tempfile_in(parent)
        .map_err(LocalError::from)?;
    stage.write_all(&request.bytes).map_err(LocalError::from)?;
    stage.as_file().sync_all().map_err(LocalError::from)?;
    plain_directory(parent, false)?;
    stage.persist_noclobber(path).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            conflict("a project entry already exists at the upload path")
        } else {
            LocalError::from(error.error).into()
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(path: &str, before: &str, content: &str) -> ProjectFileSave {
        ProjectFileSave {
            path: path.into(),
            expected_sha256: digest(before.as_bytes()),
            content: content.into(),
        }
    }

    #[test]
    fn conditional_saves_preserve_bytes_and_refuse_conflicts_and_hidden_paths() {
        let root = crate::workspace::test_tempdir();
        let path = root.path().join("main.rs");
        fs::write(&path, "// 旧\r\n").unwrap();
        save(root.path(), &request("main.rs", "// 旧\r\n", "// 新\r\n")).unwrap();
        save(root.path(), &request("main.rs", "// 旧\r\n", "// 新\r\n")).unwrap();
        assert!(matches!(
            save(root.path(), &request("main.rs", "// 旧\r\n", "losing edit")),
            Err(WorkspaceError::Local(LocalError::Service {
                kind: super::super::ReplyKind::Conflict,
                ..
            }))
        ));
        assert_eq!(fs::read_to_string(path).unwrap(), "// 新\r\n");
        for path in ["../main.rs", ".git/config", ".ENV.local", "missing"] {
            assert!(save(root.path(), &request(path, "", "payload")).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_preserves_executable_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let project = crate::workspace::test_tempdir();
        let other = crate::workspace::test_tempdir();
        let outside = other.path().join("script.sh");
        fs::write(&outside, "outside").unwrap();
        let script = project.path().join("script.sh");
        fs::write(&script, "old").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&outside, project.path().join("linked.sh")).unwrap();
        symlink(other.path(), project.path().join("linked-dir")).unwrap();
        for path in ["linked.sh", "linked-dir/script.sh"] {
            assert!(save(project.path(), &request(path, "outside", "changed")).is_err());
        }
        save(project.path(), &request("script.sh", "old", "new")).unwrap();
        assert_eq!(
            script.metadata().unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
    }
}
