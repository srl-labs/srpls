//! Checking one file from the command line, as the server checks a document.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustyang::Schema;
use serde_json::json;

use crate::check::{self, Diag};
use crate::lang::{Format, Nos};

pub struct Options {
    pub file: PathBuf,
    /// Whether the problems are printed as a list of JSON, which is empty when there are none.
    pub json: bool,
    pub models: Models,
}

/// Which models to read.
pub struct Models {
    pub nos: Nos,
    /// The version, in place of the one that a file names.
    pub version: Option<String>,
    /// A directory of models that are read as they are, whatever the version.
    pub model_dir: Option<PathBuf>,
    /// Whether models that are not under `home` are fetched.
    pub download: bool,
    /// Where the models of every NOS are kept: `~/.srpls`.
    pub home: PathBuf,
}

/// Prints what is wrong with the file, a line for each problem, and gives the exit code: 0 when
/// nothing is wrong, 1 when something is, 2 when the file could not be checked.
pub fn run(options: &Options, out: &mut impl Write) -> i32 {
    let checked = problems(options).and_then(|(text, found)| {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut list = Vec::new();
        for diag in &found {
            // The column is counted in characters, from 1.
            let before = lines.get(diag.line).and_then(|line| line.get(..diag.start)).unwrap_or("");
            let (kind, message) = (if diag.warning { "warning" } else { "error" }, diag.message.replace('\n', " "));
            let (line, column) = (diag.line + 1, before.chars().count() + 1);
            if options.json {
                list.push(json!({"line": line, "column": column, "severity": kind, "message": message}));
                continue;
            }
            writeln!(out, "{}:{line}:{column}: {kind}: {message}", options.file.display()).map_err(|error| error.to_string())?;
        }
        if options.json {
            writeln!(out, "{}", json!(list)).map_err(|error| error.to_string())?;
        }
        Ok(found.len())
    });
    match checked {
        Ok(0) => 0,
        Ok(_) => 1,
        Err(why) => {
            eprintln!("srpls: {why}");
            2
        }
    }
}

/// The text of the file and what is wrong with it, or why it could not be checked.
fn problems(options: &Options) -> Result<(String, Vec<Diag>), String> {
    let (nos, file) = (options.models.nos, options.file.display());
    let text = std::fs::read_to_string(&options.file).map_err(|error| format!("{file}: {error}"))?;
    let version = options.models.version.clone().unwrap_or_else(|| nos.version(&text));
    // The commands of the classic CLI are in the program: no models are read for it.
    if nos.format(&text) == Format::Classic {
        let found = check::classic(nos, &text, &version);
        return Ok((text, found));
    }
    if version.is_empty() && options.models.model_dir.is_none() {
        return Err(format!("{file} names no version: give one with --version, or the models with --model-dir"));
    }
    let schema = options.models.read(&version)?;
    let found = check::document(nos, &text, Some(schema.root()));
    Ok((text, found))
}

impl Models {
    /// Reads the models of a version, which are fetched if they are not there.
    pub fn read(&self, version: &str) -> Result<Schema, String> {
        let nos = self.nos;
        let dir = match &self.model_dir {
            Some(dir) => dir.clone(),
            None => {
                // The version becomes part of a path and of an address.
                if version.is_empty() || !version.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.') {
                    return Err(format!("'{version}' is no version: give one with --version, or the models with --model-dir"));
                }
                let (base, prefix) = nos.models();
                let dir = self.home.join(base).join("yang").join(format!("{prefix}{version}"));
                if !dir.is_dir() {
                    if !self.download {
                        return Err(format!("no models of {version} in {}", dir.display()));
                    }
                    download(nos, version, &dir)?;
                }
                dir
            }
        };
        eprintln!("srpls: reading the models in {}", dir.display());
        let schema = crate::read_models(nos, &dir).filter(|schema| schema.root().children().next().is_some());
        schema.ok_or_else(|| format!("no models of {} in {}", nos.name(), dir.display()))
    }
}

/// Fetches the models of a version from the repository of the NOS into `dir`, laid out as the
/// VS Code extension lays them out.
// ponytail: `curl` and `tar` do the work, which Linux, macOS and Windows 10 come with. Take an
// HTTP client and unpack the archive here if this has to run where they are missing.
fn download(nos: Nos, version: &str, dir: &Path) -> Result<(), String> {
    let (repository, tag) = match nos {
        Nos::Sros => ("7x50_YangModels", format!("sros_{}", version.to_lowercase())),
        Nos::Srlinux => ("srlinux-yang-models", format!("v{version}")),
    };
    let url = format!("https://github.com/nokia-steward/{repository}/archive/refs/tags/{tag}.tar.gz");
    eprintln!("srpls: downloading {url}");
    // The archive is unpacked beside the directory, under a name that is no version, and moved
    // there whole.
    let part = dir.with_file_name(format!("part-{tag}"));
    let _ = std::fs::remove_dir_all(&part);
    let fetch = || -> io::Result<Result<(), String>> {
        std::fs::create_dir_all(&part)?;
        let mut curl = Command::new("curl").args(["-sSfL", &url]).stdout(Stdio::piped()).spawn()?;
        let archive = curl.stdout.take().map_or_else(Stdio::null, Stdio::from);
        let unpacked = Command::new("tar").args(["-xzf", "-", "--strip-components=1", "-C"]).arg(&part).stdin(archive).stderr(Stdio::piped()).output()?;
        // `curl` has said why it failed, and what `tar` says of half an archive adds nothing.
        if !curl.wait()?.success() {
            return Ok(Err("the download failed".to_owned()));
        }
        Ok(if unpacked.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&unpacked.stderr).trim().to_owned()) })
    };
    let moved = match fetch() {
        Ok(fetched) => fetched.and_then(|()| std::fs::rename(&part, dir).map_err(|error| error.to_string())),
        Err(error) => Err(format!("curl and tar are needed: {error}")),
    };
    moved.map_err(|why| {
        let _ = std::fs::remove_dir_all(&part);
        format!("could not get the models of {version} from {url}: {why}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MODULE;

    #[test]
    fn a_file_is_checked_with_the_models_it_is_given() {
        let dir = std::env::temp_dir().join(format!("srpls-validate-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(dir.join("models/srl_nokia-test.yang"), MODULE).unwrap();
        let checked_as = |json: bool, nos: Nos, models: Option<&str>, text: &str| {
            let file = dir.join("config");
            std::fs::write(&file, text).unwrap();
            let models = Models { nos, version: None, model_dir: models.map(|models| dir.join(models)), download: false, home: dir.join("home") };
            let options = Options { file, json, models };
            let mut said = Vec::new();
            let code = run(&options, &mut said);
            (code, String::from_utf8(said).unwrap().replace(&dir.join("config").display().to_string(), "config"))
        };
        let checked = |nos: Nos, models: Option<&str>, text: &str| checked_as(false, nos, models, text);
        let brace = "interface ethernet-1/1 {\n    bogus\n    mtu 1\n}\n";
        assert_eq!(checked(Nos::Srlinux, Some("models"), brace), (1, "config:2:5: error: Unknown path element 'bogus'\nconfig:3:9: error: Value '1' is out of range for uint16 (1500..9500)\n".to_owned()));
        // `é` is two bytes and one column.
        assert_eq!(checked(Nos::Srlinux, Some("models"), "/interface é1 mtu 1\n").1, "config:1:19: error: Value '1' is out of range for uint16 (1500..9500)\n");
        assert_eq!(checked(Nos::Srlinux, Some("models"), "/interface ethernet-1/1 mtu 9000\n"), (0, String::new()));
        let listed = |text: &str| checked_as(true, Nos::Srlinux, Some("models"), text);
        assert_eq!(listed("/interface é1 mtu 1\n"), (1, "[{\"column\":19,\"line\":1,\"message\":\"Value '1' is out of range for uint16 (1500..9500)\",\"severity\":\"error\"}]\n".to_owned()));
        assert_eq!(listed("/interface ethernet-1/1 mtu 9000\n"), (0, "[]\n".to_owned()));
        // Without models there is nothing to check against: no version, none of it, an empty directory.
        assert_eq!(checked(Nos::Srlinux, None, brace).0, 2);
        assert_eq!(checked(Nos::Srlinux, None, "# version=1.0.0\n").0, 2);
        assert_eq!(checked(Nos::Srlinux, Some("home"), brace).0, 2);
        // The classic CLI needs none.
        let classic = "configure\n    system\n        name \"r1\"\n        bogus 1\n    exit\nexit all\n";
        assert_eq!(checked(Nos::Sros, None, classic), (1, "config:4:9: warning: Unknown classic command: bogus\n".to_owned()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
