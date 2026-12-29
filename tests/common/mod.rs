//! What the tests of the frontends share: they run the `music` program over a test library, as a
//! user would.

// Each test binary uses its own part of this module.
#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use music::testing::{TestLibrary, copy_dir, retry_for, testdata};

/// How long the tests wait for another process to do its work.
pub const TIMEOUT: Duration = Duration::from_secs(10);

pub struct Output {
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The JSON that the command printed.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("not JSON ({e}):\n{}", self.stdout))
    }

    /// The name of the error that the command failed with.
    pub fn error(&self) -> &str {
        self.stdout.split(':').next().unwrap()
    }
}

/// A run of the `music` program over a library. The program runs in the directory of the library.
pub struct Music {
    command: Command,
    args: Vec<String>,
    stdin: String,
    exit_code: i32,
}

/// Run the program: `music(&library, &["releases", "print-all"]).run()`.
pub fn music(library: &TestLibrary, args: &[&str]) -> Music {
    music_with_config(&library.config_path, library.dir(), args)
}

pub fn music_with_config(config_path: &Path, dir: &Path, args: &[&str]) -> Music {
    let mut command = Command::new(env!("CARGO_BIN_EXE_music"));
    command.arg("--config").arg(config_path).args(args).current_dir(dir);
    Music {
        command,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        stdin: String::new(),
        exit_code: 0,
    }
}

impl Music {
    /// Type into the program.
    pub fn stdin(mut self, stdin: &str) -> Self {
        stdin.clone_into(&mut self.stdin);
        self
    }

    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.command.env(key, value);
        self
    }

    /// Expect the program to exit with this status code, rather than with success.
    pub fn exits(mut self, exit_code: i32) -> Self {
        self.exit_code = exit_code;
        self
    }

    /// Run the program to its end, and assert on its status code.
    pub fn run(mut self) -> Output {
        let mut child = self
            .command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(self.stdin.as_bytes());
        let output = child.wait_with_output().unwrap();
        let output = (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        );
        self.check(output.0, &output.1, &output.2);
        Output {
            stdout: output.1,
            stderr: output.2,
        }
    }

    /// Run a command that leaves a daemon behind. The output of such a command cannot be captured,
    /// as the daemon keeps it open.
    pub fn run_daemon(mut self) {
        let status = self
            .command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        self.check(status.code(), "", "");
    }

    fn check(&self, code: Option<i32>, stdout: &str, stderr: &str) {
        assert_eq!(
            code,
            Some(self.exit_code),
            "music {} exited {code:?}:\n{stdout}\n{stderr}",
            self.args.join(" ")
        );
    }
}

/// The library of the walkthroughs: the three test releases, and the cache of `music cache update`.
pub fn walkthrough_library() -> TestLibrary {
    let library = TestLibrary::empty();
    for release in ["Test Release 1", "Test Release 2", "Test Release 3"] {
        copy_dir(&testdata().join(release), &library.source_dir().join(release));
    }
    music(&library, &["cache", "update"]).run();
    library
}

/// The release with a title, as `releases print-all` prints it.
pub fn release(library: &TestLibrary, title: &str) -> serde_json::Value {
    let releases = music(library, &["releases", "print-all"]).run().json();
    let mut matching = releases
        .as_array()
        .unwrap()
        .iter()
        .filter(|release| release["releasetitle"] == title);
    let release = matching.next().unwrap_or_else(|| panic!("no release titled {title}"));
    assert!(matching.next().is_none(), "more than one release titled {title}");
    release.clone()
}

/// The values of a key in each object of a JSON array.
pub fn strings(values: &serde_json::Value, key: &str) -> Vec<String> {
    values
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value[key].as_str().unwrap().to_owned())
        .collect()
}

/// The names of the entries of a directory, sorted.
pub fn entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The paths of the entries of a directory whose names contain a string, sorted.
pub fn entries_with(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().contains(needle))
        .collect();
    paths.sort();
    paths
}

fn is_mounted(mount_dir: &Path) -> bool {
    fs::read_dir(mount_dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// Wait for the virtual filesystem of a library to be unmounted.
pub fn wait_for_unmount(library: &TestLibrary) {
    let mount_dir = library.mount_dir();
    assert!(
        retry_for(TIMEOUT, || !is_mounted(&mount_dir)),
        "timed out waiting for the virtual filesystem to unmount"
    );
}

/// The virtual filesystem of a library, mounted by another process until this is dropped.
pub struct Mount<'a> {
    library: &'a TestLibrary,
    process: Child,
}

/// Mount the virtual filesystem of a library. Returns `None` on a macOS machine that cannot mount
/// a FUSE filesystem: macFUSE needs an approval in the System Settings that the hosted CI runners
/// cannot give, and the tests that need a mount pass without one there.
pub fn mount(library: &TestLibrary) -> Option<Mount<'_>> {
    let mut process = Command::new(env!("CARGO_BIN_EXE_music"))
        .arg("--config")
        .arg(&library.config_path)
        .args(["fs", "mount", "--foreground"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mount_dir = library.mount_dir();
    let mut exited = false;
    // Mounting takes more than two seconds with macFUSE, and about 100ms on Linux.
    let mounted = retry_for(TIMEOUT, || {
        exited = process.try_wait().unwrap().is_some();
        exited || is_mounted(&mount_dir)
    }) && !exited;
    let mount = Mount { library, process };
    if mounted {
        return Some(mount);
    }
    drop(mount);
    assert!(
        cfg!(target_os = "macos"),
        "the virtual filesystem did not mount; the tests need /dev/fuse"
    );
    eprintln!("skipped: macFUSE cannot mount a FUSE filesystem on this machine");
    None
}

impl Drop for Mount<'_> {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_music"))
            .arg("--config")
            .arg(&self.library.config_path)
            .args(["fs", "unmount"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let mut exited = false;
        retry_for(TIMEOUT, || {
            exited = self.process.try_wait().is_ok_and(|status| status.is_some());
            exited
        });
        if !exited {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

/// Compare the output of a command to the snapshot of it in `tests/cli/snapshots`. Run the tests
/// with `MUSIC_UPDATE_SNAPSHOTS=1` (`make snapshot`) to write the snapshots after an intended
/// change of the output.
pub fn assert_snapshot(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cli/snapshots")
        .join(name);
    if std::env::var_os("MUSIC_UPDATE_SNAPSHOTS").is_some() {
        fs::write(&path, actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(&path).unwrap_or_else(|e| panic!("no snapshot {}: {e}", path.display()));
    assert_eq!(actual, expected, "the output differs from the snapshot {name}");
}
