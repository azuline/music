//! The terminal interactions of the CLI: styled output, confirmation prompts, and editing text in
//! `$EDITOR`. These are the parts of a command that a human drives.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cli::CliError;

#[derive(Debug, Clone, Copy, Default)]
pub struct Style {
    pub fg: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    pub underline: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum Color {
    Red,
    Green,
}

impl Style {
    pub const BOLD: Style = Style {
        fg: None,
        bold: true,
        dim: false,
        underline: false,
    };
    pub const DIM: Style = Style {
        fg: None,
        bold: false,
        dim: true,
        underline: false,
    };
    pub const UNDERLINE: Style = Style {
        fg: None,
        bold: false,
        dim: false,
        underline: true,
    };
    pub const RED: Style = Style {
        fg: Some(Color::Red),
        bold: false,
        dim: false,
        underline: false,
    };

    /// Wrap the text in the ANSI escape codes of the style, whether or not the output is a terminal.
    pub fn paint(self, text: &str) -> String {
        let mut out = String::new();
        match self.fg {
            Some(Color::Red) => out.push_str("\x1b[31m"),
            Some(Color::Green) => out.push_str("\x1b[32m"),
            None => {}
        }
        if self.bold {
            out.push_str("\x1b[1m");
        }
        if self.dim {
            out.push_str("\x1b[2m");
        }
        if self.underline {
            out.push_str("\x1b[4m");
        }
        out.push_str(text);
        out.push_str("\x1b[0m");
        out
    }
}

/// Style the text if standard output is a terminal. Output that is piped or redirected is plain.
pub fn style(text: &str, style: Style) -> String {
    if io::stdout().is_terminal() {
        style.paint(text)
    } else {
        text.to_owned()
    }
}

/// Write to standard output. A closed pipe ends the process, as there is no one left to print to.
pub fn echo_raw(text: &str) {
    let mut stdout = io::stdout().lock();
    if stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()).is_err() {
        std::process::exit(1);
    }
}

/// Write a line to standard output.
pub fn echo(text: &str) {
    echo_raw(&format!("{text}\n"));
}

/// Read a line from standard input, without its line ending. The end of the input aborts.
fn read_line() -> Result<String, CliError> {
    let mut line = String::new();
    match io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => Err(CliError::Abort),
        Ok(_) => {
            if line.ends_with('\n') {
                line.pop();
                if line.ends_with('\r') {
                    line.pop();
                }
            }
            Ok(line)
        }
    }
}

/// Ask a yes or no question until it is answered. An empty answer is the default.
pub fn confirm(text: &str, default: bool) -> Result<bool, CliError> {
    let choices = if default { "Y/n" } else { "y/N" };
    loop {
        echo_raw(&format!("{text} [{choices}]"));
        match read_line()?.trim().to_lowercase().as_str() {
            "y" | "yes" | "1" | "true" | "t" | "on" => return Ok(true),
            "n" | "no" | "0" | "false" | "f" | "off" => return Ok(false),
            "" => return Ok(default),
            _ => echo("Error: invalid input"),
        }
    }
}

/// Ask for a value until one is entered.
pub fn prompt(text: &str) -> Result<String, CliError> {
    loop {
        echo_raw(&format!("{text}: "));
        let value = read_line()?;
        if !value.is_empty() {
            return Ok(value);
        }
    }
}

/// The editor to run: `$VISUAL`, then `$EDITOR`, then the first of a few common editors that is
/// installed.
fn find_editor() -> String {
    for key in ["VISUAL", "EDITOR"] {
        if let Ok(editor) = std::env::var(key)
            && !editor.is_empty()
        {
            return editor;
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for editor in ["sensible-editor", "vim", "nano"] {
        if std::env::split_paths(&path).any(|dir| dir.join(editor).is_file()) {
            return editor.to_owned();
        }
    }
    "vi".to_owned()
}

/// A temporary file that is deleted when it goes out of scope.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    /// Create a file that only the user can read, with a name that no other process picks.
    fn create(extension: &str) -> io::Result<(TemporaryFile, File)> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        for attempt in 0..100u32 {
            let name = format!(
                "editor-{}-{}{extension}",
                std::process::id(),
                nanos.wrapping_add(attempt)
            );
            let path = std::env::temp_dir().join(name);
            match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                Ok(file) => return Ok((TemporaryFile(path), file)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to create a temporary file",
        ))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Open the text in the user's editor and return the edited text, or None if the editor was closed
/// without saving.
pub fn edit(text: &str, extension: &str) -> Result<Option<String>, CliError> {
    let editor = find_editor();
    let (tmp, mut file) = TemporaryFile::create(extension)?;
    file.write_all(text.as_bytes())?;
    if !text.is_empty() && !text.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    // Backdate the file, so that a save within the same tick of the filesystem's clock is still a
    // change of its modification time.
    let written_at = file.metadata()?.modified()? - Duration::from_secs(2);
    file.set_modified(written_at)?;
    drop(file);

    let failed = |reason: String| CliError::Failure(format!("{editor}: Editing failed{reason}"));
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(&tmp.0)
        .status()
        .map_err(|e| failed(format!(": {e}")))?;
    if !status.success() {
        return Err(failed(String::new()));
    }

    if fs::metadata(&tmp.0)?.modified()? == written_at {
        return Ok(None);
    }
    let edited = fs::read(&tmp.0)?;
    let edited =
        String::from_utf8(edited).map_err(|e| CliError::Failure(format!("The edited text is not valid UTF-8: {e}")))?;
    let edited = edited.strip_prefix('\u{feff}').unwrap_or(&edited);
    Ok(Some(edited.replace("\r\n", "\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_paint() {
        assert_eq!(Style::RED.paint("x"), "\x1b[31mx\x1b[0m");
        let style = Style {
            fg: Some(Color::Green),
            bold: true,
            dim: true,
            underline: true,
        };
        assert_eq!(style.paint("x"), "\x1b[32m\x1b[1m\x1b[2m\x1b[4mx\x1b[0m");
        assert_eq!(Style::default().paint(""), "\x1b[0m");
    }
}
