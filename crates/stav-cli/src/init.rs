//! The `init` command: writing a first program.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::{Status, io_error};

/// The name of the file that the command writes.
const FILE_NAME: &str = "app.stav";

/// The program that the command writes.
const PROGRAM: &str = include_str!("init.stav");

/// The arguments of `init`.
#[derive(Debug, clap::Args)]
pub(crate) struct InitArgs {
    /// The directory to write the program into, which is created when it does
    /// not exist.
    #[arg(value_name = "DIR", default_value = ".")]
    dir: PathBuf,
}

/// Writes a first program as `app.stav` into a directory and prints the
/// command that evaluates it. Changes nothing when the name is taken.
///
/// # Errors
///
/// Returns an error when the directory or the file cannot be created, or
/// standard output cannot be written.
pub(crate) fn run(args: &InitArgs) -> io::Result<Status> {
    let dir = args.dir.strip_prefix(".").unwrap_or(&args.dir);
    let path = dir.join(FILE_NAME);
    fs::create_dir_all(&args.dir).map_err(|e| io_error("create", &args.dir, &e))?;
    // Creating the file fails for anything that has its name, also for a link
    // to a file that does not exist.
    let mut file = match File::create_new(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            writeln!(
                io::stderr().lock(),
                "error: `{}` exists already, so nothing was changed",
                path.display()
            )?;
            return Ok(Status::Usage);
        }
        Err(error) => return Err(io_error("create", &path, &error)),
    };
    if let Err(error) = file.write_all(PROGRAM.as_bytes()) {
        let _ = fs::remove_file(&path);
        return Err(io_error("write", &path, &error));
    }
    writeln!(
        io::stdout().lock(),
        "wrote `{}`, which this command evaluates:\n\n  stav eval {}",
        path.display(),
        shell_word(&path)
    )?;
    Ok(Status::Success)
}

/// Returns `path` as one argument of a shell command that is no option.
fn shell_word(path: &Path) -> String {
    let mut word = path.display().to_string();
    if word.starts_with('-') {
        word.insert_str(0, "./");
    }
    let plain = |c: char| c.is_alphanumeric() || "/._-+,:@%".contains(c);
    match word.chars().all(plain) {
        true => word,
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}
