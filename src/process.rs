//! Child processes: bounded, captured runs of the devtunnel CLI and checked
//! runs of systemd tools.

use std::ffi::OsString;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::process::{Child, Command};

use crate::error::{Error, Result};

/// Limit for every devtunnel CLI command.
pub(crate) const CLI_TIMEOUT: Duration = Duration::from_secs(45);

/// A finished child whose output was captured. Standard error is discarded:
/// arbitrary CLI output never reaches service logs.
#[derive(Debug)]
pub(crate) struct Captured {
	pub status: ExitStatus,
	pub stdout: Vec<u8>,
}

fn command(argv: &[OsString]) -> Command {
	let mut command = Command::new(&argv[0]);
	command.args(&argv[1..]).stdin(Stdio::null());
	command
}

fn spawn_error(argv: &[OsString], error: &std::io::Error) -> Error {
	Error::io(error, Some(Path::new(&argv[0])))
}

/// A concurrent fork can briefly inherit an executable's write handle even
/// after its creator closes it. Linux then rejects exec with ETXTBSY. Retry
/// only that pre-exec failure: eight attempts, with at most 1.27 s of backoff.
/// Never retry a child that has actually started (including signal exits).
async fn spawn(command: &mut Command) -> std::io::Result<Child> {
	for attempt in 0..8 {
		match command.spawn() {
			Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 7 => {
				tokio::time::sleep(Duration::from_millis(10 << attempt)).await;
			}
			result => return result,
		}
	}
	unreachable!("the last spawn attempt always returns")
}

/// Runs `argv` with standard input closed and both output streams captured,
/// and kills it once `timeout` elapses, including any spawn retries.
pub(crate) async fn capture(argv: &[OsString], timeout: Duration) -> Result<Captured> {
	let run = async {
		let child = spawn(
			command(argv)
				.stdout(Stdio::piped())
				.stderr(Stdio::piped())
				.kill_on_drop(true),
		)
		.await
		.map_err(|error| spawn_error(argv, &error))?;
		let output = child.wait_with_output().await?;
		Ok(Captured {
			status: output.status,
			stdout: output.stdout,
		})
	};
	match tokio::time::timeout(timeout, run).await {
		Ok(result) => result,
		// Dropping the future kills the child (kill_on_drop).
		Err(_) => Err(Error::timeout(argv, timeout.as_secs())),
	}
}

/// Runs `argv` with inherited output streams; an unsuccessful exit is an
/// error, like Python's `subprocess.run(..., check=True)`.
pub(crate) async fn check(argv: &[OsString]) -> Result<()> {
	let status = spawn(&mut command(argv))
		.await
		.map_err(|error| spawn_error(argv, &error))?
		.wait()
		.await
		.map_err(|error| spawn_error(argv, &error))?;
	if status.success() {
		Ok(())
	} else {
		Err(Error::called_process(argv, status))
	}
}

/// An argument array from anything path- or string-like.
#[macro_export]
macro_rules! argv {
	($($arg:expr),* $(,)?) => {
		[$(::std::ffi::OsString::from($arg)),*]
	};
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn capture_returns_status_and_stdout_only() {
		let argv = argv!["/bin/sh", "-c", "echo out; echo err >&2; exit 3"];
		let captured = capture(&argv, CLI_TIMEOUT).await.unwrap();
		assert_eq!(captured.status.code(), Some(3));
		assert_eq!(captured.stdout, b"out\n");
	}

	#[tokio::test]
	async fn capture_kills_after_timeout() {
		let argv = argv!["/bin/sh", "-c", "sleep 30"];
		let error = capture(&argv, Duration::from_millis(100))
			.await
			.unwrap_err();
		assert_eq!(error.name(), "TimeoutExpired");
	}

	#[tokio::test(start_paused = true)]
	async fn missing_program_is_file_not_found() {
		let started = tokio::time::Instant::now();
		let error = check(&argv!["/nonexistent/program"]).await.unwrap_err();
		assert_eq!(
			error.to_string(),
			"FileNotFoundError: [Errno 2] No such file or directory: '/nonexistent/program'"
		);
		assert_eq!(started.elapsed(), Duration::ZERO);
	}

	#[tokio::test]
	async fn signal_termination_is_distinct_from_exit_137() {
		use std::os::unix::process::ExitStatusExt;
		let killed = capture(&argv!["/bin/sh", "-c", "kill -9 $$"], CLI_TIMEOUT)
			.await
			.unwrap();
		assert_eq!(killed.status.signal(), Some(9));
		assert_eq!(crate::error::exit_code(killed.status), -9);
		let exited = capture(&argv!["/bin/sh", "-c", "exit 137"], CLI_TIMEOUT)
			.await
			.unwrap();
		assert_eq!(crate::error::exit_code(exited.status), 137);
		let error = check(&argv!["/bin/sh", "-c", "kill -9 $$"])
			.await
			.unwrap_err();
		assert_eq!(
			error.to_string(),
			"CalledProcessError: Command '['/bin/sh', '-c', 'kill -9 $$']' died with signal 9."
		);
	}

	#[cfg(target_os = "linux")]
	mod busy_executable {
		use std::fs::{File, Permissions};
		use std::io::Write;
		use std::os::unix::fs::PermissionsExt;
		use std::path::PathBuf;
		use std::sync::atomic::{AtomicU64, Ordering};

		use super::*;

		struct Script(PathBuf);

		impl Script {
			fn new() -> (Self, File) {
				static NEXT: AtomicU64 = AtomicU64::new(0);
				let dir = std::env::temp_dir().join(format!(
					"devtunnel-service-busy-{}-{}",
					std::process::id(),
					NEXT.fetch_add(1, Ordering::Relaxed)
				));
				std::fs::create_dir(&dir).unwrap();
				let script = Self(dir.join("cli"));
				let mut writer = File::create_new(&script.0).unwrap();
				writer.write_all(b"#!/bin/sh\nprintf 'out\\n'\n").unwrap();
				writer
					.set_permissions(Permissions::from_mode(0o755))
					.unwrap();
				(script, writer)
			}
		}

		impl Drop for Script {
			fn drop(&mut self) {
				let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
			}
		}

		#[tokio::test]
		async fn capture_retries_until_writer_closes() {
			let (script, writer) = Script::new();
			let argv = argv![&script.0];
			let run = capture(&argv, CLI_TIMEOUT);
			tokio::pin!(run);
			tokio::select! {
				biased;
				result = &mut run => panic!("completed while executable was open for writing: {result:?}"),
				() = tokio::time::sleep(Duration::from_millis(30)) => drop(writer),
			}
			let captured = run.await.unwrap();
			assert!(captured.status.success(), "{captured:?}");
			assert_eq!(captured.stdout, b"out\n");
		}

		#[tokio::test]
		async fn check_retries_until_writer_closes() {
			let (script, writer) = Script::new();
			let argv = argv![&script.0];
			let run = check(&argv);
			tokio::pin!(run);
			tokio::select! {
				biased;
				result = &mut run => panic!("completed while executable was open for writing: {result:?}"),
				() = tokio::time::sleep(Duration::from_millis(30)) => drop(writer),
			}
			run.await.unwrap();
		}

		#[tokio::test(start_paused = true)]
		async fn busy_retry_budget_is_bounded() {
			let (script, _writer) = Script::new();
			let started = tokio::time::Instant::now();
			let error = check(&argv![&script.0]).await.unwrap_err();
			assert_eq!(
				error.to_string(),
				Error::io(&std::io::Error::from_raw_os_error(26), Some(&script.0)).to_string()
			);
			assert_eq!(started.elapsed(), Duration::from_millis(1270));
		}

		#[tokio::test(start_paused = true)]
		async fn capture_timeout_includes_busy_retries() {
			let (script, _writer) = Script::new();
			let started = tokio::time::Instant::now();
			let error = capture(&argv![&script.0], Duration::from_millis(25))
				.await
				.unwrap_err();
			assert_eq!(error.name(), "TimeoutExpired", "{error}");
			assert_eq!(started.elapsed(), Duration::from_millis(25));
		}

		#[tokio::test(start_paused = true)]
		async fn permission_denied_is_not_retried() {
			let (script, writer) = Script::new();
			writer
				.set_permissions(Permissions::from_mode(0o644))
				.unwrap();
			drop(writer);
			let started = tokio::time::Instant::now();
			let error = capture(&argv![&script.0], CLI_TIMEOUT).await.unwrap_err();
			assert_eq!(error.name(), "PermissionError", "{error}");
			assert_eq!(started.elapsed(), Duration::ZERO);
		}
	}

	#[tokio::test]
	async fn check_reports_exit_status() {
		let error = check(&argv!["/bin/sh", "-c", "exit 4"]).await.unwrap_err();
		assert_eq!(error.name(), "CalledProcessError");
		assert!(
			error
				.message()
				.ends_with("returned non-zero exit status 4.")
		);
	}
}
