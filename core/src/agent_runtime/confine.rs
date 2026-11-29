//! Per-session limits on what an agent and the client operations it asks
//! for can do.
//!
//! Agent processes, the terminals Cabin opens for them, and agent CLI
//! terminals run with `no_new_privs`: setuid programs such as `sudo` cannot
//! raise their privileges, so the guest user's sudo rights stay with Cabin's
//! own provisioning over SSH. ACP file reads and writes and terminal working
//! directories stay inside the session's workspace or worktree, writes and
//! terminals are refused while the chat is in Plan mode, and only Full
//! access reaches outside the workspace.

use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::model::ChatPermissionMode;

/// Make `command`'s process (and everything it starts) unable to gain
/// privileges through setuid or file capabilities.
pub fn no_new_privileges(command: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl is async-signal-safe and touches only this process.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// The same limit for a command started through a PTY: `setpriv` from
/// util-linux sets `no_new_privs` and then runs the command.
pub fn no_new_privileges_argv(argv: Vec<String>) -> Vec<String> {
    const SETPRIV: &str = "/usr/bin/setpriv";
    if !cfg!(target_os = "linux") || !Path::new(SETPRIV).is_file() {
        return argv;
    }
    let mut wrapped = vec![SETPRIV.to_string(), "--no-new-privs".into(), "--".into()];
    wrapped.extend(argv);
    wrapped
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Run,
}

/// Lexically normalize an absolute path (no `..` escapes through text).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Resolve as much of `path` as exists, so a symlink inside the workspace
/// that points outside it is judged by where it leads.
fn resolve(path: &Path) -> PathBuf {
    let path = normalize(path);
    let mut existing = path.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = existing.canonicalize() {
            let mut real = real;
            for part in rest.iter().rev() {
                real.push(part);
            }
            return real;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path,
        }
    }
}

/// Check one client operation against the session's workspace and mode.
pub fn check(
    root: &Path,
    path: &Path,
    access: Access,
    permission: ChatPermissionMode,
) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("File paths must be absolute".into());
    }
    if permission == ChatPermissionMode::Plan && access != Access::Read {
        return Err(
            "This chat is in Plan mode: it can read files but not change them or run commands"
                .into(),
        );
    }
    let resolved = resolve(path);
    let root = resolve(root);
    if !resolved.starts_with(&root) && permission != ChatPermissionMode::FullAccess {
        return Err(format!(
            "{} is outside this session's folder {}; only Full access reaches other folders",
            path.display(),
            root.display()
        ));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_stay_in_the_workspace_and_plan_mode_only_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("work");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let outside = dir.path().join("secrets");
        std::fs::create_dir_all(&outside).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        use ChatPermissionMode::*;
        assert!(check(&root, &root.join("src/a.rs"), Access::Write, Auto).is_ok());
        assert!(check(&root, &root.join("new/dir/file"), Access::Write, Auto).is_ok());
        assert!(check(&root, &root.join("../secrets/x"), Access::Read, Auto).is_err());
        #[cfg(unix)]
        assert!(check(&root, &root.join("link/x"), Access::Write, Auto).is_err(), "a symlink out is outside");
        assert!(check(&root, &outside.join("x"), Access::Read, FullAccess).is_ok());
        assert!(check(&root, &root.join("src/a.rs"), Access::Write, Plan).is_err());
        assert!(check(&root, &root.join("src/a.rs"), Access::Run, Plan).is_err());
        assert!(check(&root, &root.join("src/a.rs"), Access::Read, Plan).is_ok());
        assert!(check(&root, Path::new("relative"), Access::Read, Auto).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn confined_processes_cannot_gain_privileges() {
        let mut command = Command::new("sh");
        command.args(["-c", "grep NoNewPrivs /proc/self/status"]);
        no_new_privileges(&mut command);
        let output = command.output().unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains('1'), "{output:?}");
        if Path::new("/usr/bin/setpriv").is_file() {
            let argv = no_new_privileges_argv(vec!["sh".into(), "-c".into(), "grep NoNewPrivs /proc/self/status".into()]);
            let output = Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
            assert!(String::from_utf8_lossy(&output.stdout).contains('1'), "{output:?}");
        }
    }
}
