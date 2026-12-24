//! A project as it was at some git revision, put in a folder of its own. Neither the working copy nor
//! the repository is touched.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What a simulation can need. The rest of a repository, such as 3D models, can be huge.
const NEEDED: &[&str] = &[
    "kicad_sch",
    "kicad_pro",
    "kicad_pcb",
    "toml",
    "lib",
    "mod",
    "model",
    "mdl",
    "sub",
    "subckt",
    "cir",
    "ckt",
    "sp",
    "spi",
    "spice",
    "inc",
    "ibs",
    "hex",
    "elf",
    "bin",
    "txt",
];

pub struct Checkout {
    folder: PathBuf,
    /// The project in it.
    pub project: PathBuf,
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn git(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    c
}

fn answer(mut c: Command) -> Result<String, String> {
    let out = c
        .output()
        .map_err(|e| format!("git could not be run: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// `project` as it was at `revision`, anything that names a commit.
pub fn check_out(project: &Path, revision: &str) -> Result<Checkout, String> {
    let project = project
        .canonicalize()
        .map_err(|e| format!("`{}`: {e}", project.display()))?;
    let (dir, file) = if project.is_dir() {
        (project.as_path(), None)
    } else {
        (project.parent().unwrap_or(&project), project.file_name())
    };
    let commit = answer(git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    ))
    .map_err(|e| {
        if e.is_empty() {
            format!("git doesn't know `{revision}`. In CI, fetch the history too")
        } else {
            e
        }
    })?;
    let commit = commit.trim();
    let top = answer(git(dir, &["rev-parse", "--show-toplevel"]))?;
    let top = Path::new(top.trim_end_matches(['\n', '\r'])).to_path_buf();
    let within = answer(git(dir, &["rev-parse", "--show-prefix"]))?;
    let within = within.trim_end_matches(['\n', '\r']);

    let folder = std::env::temp_dir().join(format!(
        "probio-{}-{}",
        std::process::id(),
        commit.get(..12).unwrap_or(commit)
    ));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir(&folder).map_err(|e| format!("`{}`: {e}", folder.display()))?;
    let out = Checkout {
        project: file.map_or_else(|| folder.join(within), |f| folder.join(within).join(f)),
        folder,
    };

    // An index of our own, so that the one of the repository stays as it is.
    let index = out.folder.join(".index");
    let mut read = git(&top, &["read-tree", commit]);
    read.env("GIT_INDEX_FILE", &index);
    answer(read)?;
    let mut list = git(&top, &["ls-files", "-z"]);
    list.env("GIT_INDEX_FILE", &index);
    let wanted: String = answer(list)?
        .split_inclusive('\0')
        .filter(|f| {
            Path::new(f.trim_end_matches('\0'))
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| NEEDED.iter().any(|n| n.eq_ignore_ascii_case(e)))
        })
        .collect();
    let mut prefix = out.folder.clone().into_os_string();
    prefix.push("/");
    let mut option = std::ffi::OsString::from("--prefix=");
    option.push(prefix);
    let mut write = git(&top, &["checkout-index", "-f", "-q", "-z", "--stdin"])
        .arg(option)
        .env("GIT_INDEX_FILE", &index)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("git could not be run: {e}"))?;
    if let Some(mut input) = write.stdin.take() {
        let _ = input.write_all(wanted.as_bytes());
    }
    let done = write.wait().map_err(|e| e.to_string())?;
    if !done.success() {
        return Err(format!("git could not write out `{revision}`"));
    }
    if out.project.exists() {
        Ok(out)
    } else {
        Err(format!("the project did not exist at `{revision}`"))
    }
}
