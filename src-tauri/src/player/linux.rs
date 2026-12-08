use std::ffi::OsStr;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};

use super::protocol::{command_line, parse_line, Incoming};

pub(super) fn find_executable(name: &OsStr) -> Option<PathBuf> {
    let path = PathBuf::from(name);
    let candidates: Vec<_> = if path.components().count() > 1 || path.is_absolute() {
        vec![path]
    } else {
        let search = std::env::var_os("PATH")?;
        std::env::split_paths(&search)
            .map(|dir| dir.join(&path))
            .collect()
    };
    candidates.into_iter().find_map(|candidate| {
        let metadata = candidate.metadata().ok()?;
        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .then(|| candidate.canonicalize().ok())
            .flatten()
    })
}

struct SocketDirectory(PathBuf);

impl SocketDirectory {
    fn new() -> io::Result<Self> {
        // Keep the address short even when the user's TMPDIR is deeply nested.
        let path = PathBuf::from("/tmp").join(format!("noctane-mpv-{}", uuid::Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    fn socket(&self) -> PathBuf {
        self.0.join("ipc")
    }
}

impl Drop for SocketDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.socket());
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) async fn start_mpv(mut command: Command) -> io::Result<(UnixStream, Child, u128)> {
    let directory = SocketDirectory::new()?;
    let socket = directory.socket();
    command.arg(format!("--input-ipc-server={}", socket.display()));

    let parent = std::process::id() as libc::pid_t;
    // Only the child changes its umask and parent-death signal. All operations here
    // are system calls, and error construction does not allocate after fork.
    unsafe {
        command.pre_exec(move || {
            libc::umask(0o077);
            let zero = 0 as libc::c_ulong;
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                zero,
                zero,
                zero,
            ) < 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }

    let spawn_start = Instant::now();
    let mut child = command.spawn()?;
    let child_pid = child.id().ok_or_else(|| {
        io::Error::new(io::ErrorKind::BrokenPipe, "mpv exited before opening IPC")
    })?;
    let spawn_ms = spawn_start.elapsed().as_millis();
    let result = tokio::time::timeout(Duration::from_secs(6), async {
        let stream = loop {
            if child.try_wait()?.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "mpv exited before opening IPC",
                ));
            }
            match UnixStream::connect(&socket).await {
                Ok(stream) => break stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => return Err(error),
            }
        };
        if stream.peer_cred()?.pid().map(|pid| pid as u32) != Some(child_pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected mpv IPC peer",
            ));
        }
        // The connected client is all we need. Remove the listening pathname so
        // no other process can open it and there is nothing to leave after a crash.
        fs::remove_file(&socket)?;

        let mut reader = BufReader::new(stream);
        reader
            .get_mut()
            .write_all(command_line(0, &["get_property".into(), "mpv-version".into()]).as_bytes())
            .await?;
        let mut line = String::new();
        while reader.read_line(&mut line).await? != 0 {
            if let Some(Incoming::Reply {
                request_id: 0,
                error,
                data,
            }) = parse_line(&line)
            {
                if error == "success"
                    && data
                        .as_str()
                        .is_some_and(|version| version.starts_with("mpv "))
                {
                    return Ok(reader.into_inner());
                }
                break;
            }
            line.clear();
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "mpv did not answer its IPC handshake",
        ))
    })
    .await;

    let result = result.unwrap_or_else(|_| {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "mpv did not open its IPC socket in time",
        ))
    });
    match result {
        Ok(stream) => Ok((stream, child, spawn_ms)),
        Err(error) => {
            let _ = child.kill().await;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_directories_are_private_and_unique() {
        let first = SocketDirectory::new().unwrap();
        let second = SocketDirectory::new().unwrap();
        assert_ne!(first.socket(), second.socket());
        assert_eq!(
            first.0.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let path = first.0.clone();
        drop(first);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn an_executable_without_mpv_ipc_is_unavailable() {
        let mut command = Command::new("/bin/true");
        command.kill_on_drop(true);
        assert_eq!(
            start_mpv(command).await.unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
}
