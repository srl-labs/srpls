//! A language server for Nokia SR Linux and SR OS configs, over stdio, which also checks one
//! file from the command line.
//!
//!     srpls --nos <srlinux|sros>
//!     srpls validate --config-file <file>
//!     srpls schema --nos <srlinux|sros> --version <version> <path>
//!
//! The YANG models of a version are in `~/.srpls/<nos>/yang/<prefix><version>`, where the client
//! of the server puts them and `validate` downloads them. A document names its version in its
//! first lines.
//!
//! The server answers every message before it reads the next.

mod check;
mod classic;
mod classic_md;
mod commands;
mod complete;
mod convert;
mod lang;
mod lint;
mod lookup;
mod model;
mod outline;
mod srlinux;
mod state;
#[cfg(test)]
mod testing;
mod policy;
mod refs;
mod tokens;
mod views;
mod tree;
mod validate;
mod version;

use lang::{Format, Nos};
use rustyang::{Modules, Schema};
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The name of the server, which is the source of its diagnostics too.
const NAME: &str = "Nokia SR Language Server";

/// The version of a release is given when it is built.
const VERSION: &str = match option_env!("SRPLS_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// The longest message that is read, in bytes.
const MAX_MESSAGE: usize = 1 << 28;

/// The stack of the thread that serves, in bytes. Blocks are walked by recursion, and the main
/// thread of Windows has 1 MiB.
const STACK: usize = 64 << 20;

/// A language server for Nokia SR Linux and SR OS configs, over stdio
#[derive(clap::Parser)]
#[command(disable_version_flag = true, subcommand_negates_reqs = true)]
struct Cli {
    /// The NOS of the configs to serve
    #[arg(long, required = true)]
    nos: Option<Nos>,
    /// Print the version
    #[arg(long, exclusive = true)]
    version: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Check one config and print a line for each problem
    #[command(after_help = "Ends with 0 when nothing is wrong, 1 when something is, and 2 when the config could not be checked.")]
    Validate {
        /// The NOS, for a config not named *.sros.cfg or *.srl.cfg
        #[arg(long)]
        nos: Option<Nos>,
        /// The config to check
        #[arg(long)]
        config_file: PathBuf,
        /// The version to read it as, in place of the one that it names
        #[arg(long)]
        version: Option<String>,
        #[command(flatten)]
        from: ModelArgs,
        /// Print the problems as a JSON list
        #[arg(long)]
        json: bool,
    },
    /// Tell what can be configured at a path, and the values that it takes
    #[command(after_help = "\
Examples:
  srpls schema --nos sros --version 26.7.R1 router bgp neighbor
  srpls schema --nos srlinux --version 26.10.1 interface ethernet-1/1 subinterface

The paths of SR OS are those of the MD-CLI. Ends with 0, or with 2 when there is no such path or no models.")]
    Schema {
        /// The NOS of the models
        #[arg(long)]
        nos: Nos,
        /// The version of the models
        #[arg(long, required_unless_present = "model_dir")]
        version: Option<String>,
        #[command(flatten)]
        from: ModelArgs,
        /// Print it as JSON
        #[arg(long)]
        json: bool,
        /// The path as a config has it, with the keys of its lists or without. Without a path, the top
        path: Vec<String>,
    },
}

#[derive(clap::Args)]
struct ModelArgs {
    /// A directory of YANG models to use, whatever the version
    #[arg(long)]
    model_dir: Option<PathBuf>,
    /// Do not download models that are missing from ~/.srpls
    #[arg(long)]
    no_download: bool,
}

impl ModelArgs {
    fn models(self, nos: Nos, version: Option<String>, home: PathBuf) -> validate::Models {
        validate::Models { nos, version, model_dir: self.model_dir, download: !self.no_download, home }
    }
}

/// Prints what the models say of a path.
fn look_up(models: &validate::Models, path: &str, json: bool, out: &mut impl Write) -> Result<(), String> {
    let schema = models.read(models.version.as_deref().unwrap_or(""))?;
    let found = lookup::find(models.nos, schema.root(), path)?;
    let text = if json { serde_json::to_string(&found).map_err(|error| error.to_string())? + "\n" } else { found.text() };
    out.write_all(text.as_bytes()).map_err(|error| error.to_string())
}

fn invalid(why: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// The next message of the client, or `None` when it has closed its end.
fn read(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if input.read_line(&mut header)? == 0 {
            return Ok(None);
        }
        match header.trim_end().split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("Content-Length") => length = value.trim().parse::<usize>().ok(),
            Some(_) => {}
            None if header.trim_end().is_empty() => break,
            None => return Err(invalid("a header without a colon")),
        }
    }
    let length = length.filter(|&length| length <= MAX_MESSAGE).ok_or_else(|| invalid("a message without a usable Content-Length"))?;
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    // A body that is not JSON is read as null, a message without a method.
    Ok(Some(serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

/// Writes a message, which `body` is the JSON of.
fn write(out: &mut impl Write, body: &str) -> io::Result<()> {
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    out.flush()
}

/// The byte of `line` at UTF-16 offset `character`, which is how the protocol counts.
fn byte_at(line: &str, character: u64) -> usize {
    let mut units = 0;
    let past = |(_, c): &(usize, char)| {
        units += c.len_utf16() as u64;
        units > character
    };
    line.char_indices().find(past).map_or(line.len(), |(byte, _)| byte)
}

/// The UTF-16 offset of byte `byte` of `line`. A byte past the line is its end.
fn character(line: &str, byte: usize) -> usize {
    line.get(..byte).unwrap_or(line).encode_utf16().count()
}

/// Bytes `start..end` of line `number` as a range of the protocol.
fn range(line: &str, number: usize, start: usize, end: usize) -> Value {
    json!({"start": {"line": number, "character": character(line, start)}, "end": {"line": number, "character": character(line, end)}})
}

/// The schema of the configuration, from the models in a directory.
fn read_models(nos: Nos, dir: &Path) -> Option<Schema> {
    match Modules::load_dir(dir, nos.skip_dirs()) {
        Ok(modules) => Some(modules.compile(|module| nos.is_root(module))),
        Err(error) => {
            eprintln!("srpls: failed to load YANG models: {error}");
            None
        }
    }
}

struct Model {
    /// The configuration, which documents are written against.
    schema: Schema,
    dir: PathBuf,
    /// The state of SR OS, which has models of its own. They are read when first asked for. `None` if
    /// they cannot be.
    state: OnceCell<Option<Schema>>,
}

impl Model {
    /// The schema that has the state. On SR Linux it is among the configuration.
    fn state(&self, nos: Nos) -> Option<&Schema> {
        if nos == Nos::Srlinux {
            return Some(&self.schema);
        }
        let read = || Some(Modules::load_dir(&self.dir, nos.skip_dirs()).ok()?.compile(|module| module.starts_with("nokia-state")));
        self.state.get_or_init(read).as_ref()
    }
}

/// An open document.
struct Doc {
    text: String,
    /// The version whose models it is read with. Empty when it has none.
    version: String,
    platform: String,
    /// The version and the platform that the client was last told for it as a classic document.
    told_classic: Option<String>,
}

struct Server<W: Write> {
    nos: Nos,
    /// Where the models of every NOS are: `~/.srpls`.
    home: PathBuf,
    out: W,
    /// The first error of writing to the client.
    failed: Option<io::Error>,
    docs: HashMap<String, Doc>,
    /// The version of a document that names none, which the client sets.
    default_version: String,
    /// The models of each version that was asked for.
    models: HashMap<String, Rc<Model>>,
    /// The models by their directory: versions that fall back to one directory share them.
    dirs: HashMap<PathBuf, Rc<Model>>,
}

impl<W: Write> Server<W> {
    /// Sends a message, which `body` is the JSON of.
    fn send(&mut self, body: &str) {
        if let Err(error) = write(&mut self.out, body) {
            self.failed.get_or_insert(error);
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string());
    }

    /// The versions that there are models of.
    fn versions(&self) -> Vec<String> {
        let (base, prefix) = self.nos.models();
        let Ok(entries) = std::fs::read_dir(self.home.join(base).join("yang")) else { return Vec::new() };
        let version = |entry: std::fs::DirEntry| Some(entry.file_name().to_str()?.strip_prefix(prefix).filter(|_| entry.path().is_dir())?.to_owned());
        entries.flatten().filter_map(version).collect()
    }

    /// The directory of the models of a version, if it is there. The version is part of the
    /// path and comes from a document: it may name a directory of models and nothing else.
    fn dir_of(&self, version: &str) -> Option<PathBuf> {
        let (base, prefix) = self.nos.models();
        let plain = !version.is_empty() && !version.contains(['/', '\\']) && !version.contains("..");
        Some(self.home.join(base).join("yang").join(format!("{prefix}{version}"))).filter(|dir| plain && dir.is_dir())
    }

    /// The nearest version before `version` that there are models of, and their directory.
    fn fallback(&self, version: &str) -> Option<(String, PathBuf)> {
        let versions = self.versions();
        let nearest = version::nearest(version, versions.iter().map(String::as_str))?;
        Some((nearest.to_owned(), self.dir_of(nearest)?))
    }

    /// The models of a directory, for a version. A directory is read once.
    fn load(&mut self, version: &str, dir: &Path) -> Option<Rc<Model>> {
        if let Some(model) = self.models.get(version) {
            return Some(model.clone());
        }
        let nos = self.nos;
        let model = match self.dirs.get(dir) {
            Some(model) => model.clone(),
            None => {
                eprintln!("srpls: loading YANG models (version {version}) from {}", dir.display());
                let schema = read_models(nos, dir)?;
                let model = Rc::new(Model { schema, dir: dir.to_owned(), state: OnceCell::new() });
                self.dirs.insert(dir.to_owned(), model.clone());
                model
            }
        };
        self.models.insert(version.to_owned(), model.clone());
        Some(model)
    }

    /// The models of a version, or else of the nearest version before it, or else the newest.
    fn nearest_model(&mut self, version: &str) -> Option<Rc<Model>> {
        if let Some(model) = self.models.get(version) {
            return Some(model.clone());
        }
        let newest = || {
            let versions = self.versions();
            let newest = version::latest(versions.iter().map(String::as_str))?;
            Some((newest.to_owned(), self.dir_of(newest)?))
        };
        let exact = self.dir_of(version).map(|dir| (version.to_owned(), dir));
        let (version, dir) = exact.or_else(|| self.fallback(version)).or_else(newest)?;
        self.load(&version, &dir)
    }

    /// The models that a document is read with.
    fn model_of(&self, uri: &str) -> Option<Rc<Model>> {
        self.models.get(&self.docs.get(uri)?.version).cloned()
    }

    fn tell_version(&mut self, uri: &str, version: &str, platform: &str, format: Format, loaded: bool, loaded_version: &str) {
        let mut params = json!({"uri": uri, "version": version, "platform": platform, "format": format.name(), "modelsLoaded": loaded});
        if !loaded_version.is_empty() {
            params["loadedVersion"] = json!(loaded_version);
        }
        self.notify("srpls/versionDetected", params);
    }

    /// Tells the client what is wrong with a document, as read with the models of `version`.
    fn publish(&mut self, uri: &str, version: &str) {
        let Some(doc) = self.docs.get(uri) else { return };
        let root = self.models.get(version).map(|model| model.schema.root());
        let lines: Vec<&str> = doc.text.split('\n').collect();
        let diagnostics: Vec<Value> = check::document(self.nos, &doc.text, root)
            .iter()
            .map(|diag| {
                let line = lines.get(diag.line).copied().unwrap_or("");
                json!({"range": range(line, diag.line, diag.start, diag.end), "severity": if diag.warning { 2 } else { 1 }, "source": NAME, "message": diag.message})
            })
            .collect();
        self.notify("textDocument/publishDiagnostics", json!({"uri": uri, "diagnostics": diagnostics}));
    }

    /// Finds the version of a document and the models to read it with, and tells the client
    /// both, and what is wrong with the document.
    fn detect(&mut self, uri: &str) {
        let Some(doc) = self.docs.get(uri) else { return };
        let nos = self.nos;
        let mut version = nos.version(&doc.text);
        if version.is_empty() {
            version.clone_from(&self.default_version);
        }
        if version.is_empty() {
            version = version::latest(self.versions().iter().map(String::as_str)).unwrap_or("").to_owned();
        }
        let (platform, format, read_with) = (nos.platform(&doc.text), nos.format(&doc.text), doc.version.clone());

        // The classic CLI is in no model: none is read for it, and the client is not asked to
        // get one. It is told of the version when that changes, and not at each change.
        if format == Format::Classic {
            let told = format!("{version} {platform}");
            let Some(doc) = self.docs.get_mut(uri) else { return };
            doc.version.clear();
            if doc.told_classic.as_ref() != Some(&told) {
                doc.told_classic = Some(told);
                self.tell_version(uri, &version, platform, format, false, "");
            }
            return self.publish(uri, &version);
        }
        if let Some(doc) = self.docs.get_mut(uri) {
            doc.told_classic = None;
        }
        if version.is_empty() {
            return;
        }
        if read_with == version {
            self.publish(uri, &version);
            let Some(doc) = self.docs.get_mut(uri) else { return };
            if doc.platform != platform {
                platform.clone_into(&mut doc.platform);
                self.tell_version(uri, &version, platform, format, true, "");
            }
            return;
        }
        if let Some(doc) = self.docs.get_mut(uri) {
            platform.clone_into(&mut doc.platform);
        }
        let exact = self.dir_of(&version);
        match exact.clone().map(|dir| (String::new(), dir)).or_else(|| self.fallback(&version)) {
            Some((nearest, dir)) => {
                if self.load(&version, &dir).is_some() {
                    if let Some(doc) = self.docs.get_mut(uri) {
                        doc.version.clone_from(&version);
                    }
                    // The tokens of the document are other ones with the models.
                    self.notify("workspace/semanticTokens/refresh", Value::Null);
                    self.publish(uri, &version);
                }
                self.tell_version(uri, &version, platform, format, true, &nearest);
            }
            None => self.tell_version(uri, &version, platform, format, false, ""),
        }
        // The client gets the models of the version, and then has the document read again.
        if exact.is_none() {
            self.notify("srpls/modelsNotFound", json!({"uri": uri, "version": version}));
        }
    }

    /// Takes the text of a document that is opened or changed.
    fn update(&mut self, uri: &str, text: &str) {
        match self.docs.get_mut(uri) {
            Some(doc) => text.clone_into(&mut doc.text),
            None => drop(self.docs.insert(uri.to_owned(), Doc { text: text.to_owned(), version: String::new(), platform: String::new(), told_classic: None })),
        }
        self.notify("srpls/formatDetected", json!({"uri": uri, "format": self.nos.format(text).name()}));
        self.detect(uri);
    }

    /// The answer to a request as JSON, or the code of what is wrong with it and why.
    fn request(&mut self, method: &str, params: &Value) -> Result<String, (i32, String)> {
        if method == "workspace/executeCommand" {
            let arguments = params["arguments"].as_array().map_or(&[][..], Vec::as_slice);
            let done = self.command(params["command"].as_str().unwrap_or(""), arguments);
            return done.map(|result| result.to_string()).map_err(|why| (-32600, why));
        }
        if let Some(answer) = self.view(method, params) {
            return answer;
        }
        let nos = self.nos;
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        // The line and the byte in it of the position of a request.
        let position = |text: &str| {
            let number = params["position"]["line"].as_u64().unwrap_or(0) as usize;
            (number, byte_at(text.split('\n').nth(number).unwrap_or(""), params["position"]["character"].as_u64().unwrap_or(0)))
        };
        let (doc, model) = (self.docs.get(uri), self.model_of(uri));
        let root = model.as_ref().map(|model| model.schema.root());
        let answer = match (method, doc) {
            ("initialize", _) => json!({
                "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": {},
                    "hoverProvider": true,
                    "documentSymbolProvider": true,
                    "documentFormattingProvider": true,
                    "foldingRangeProvider": true,
                    // The commands are for the client to call: none is listed for an editor to offer.
                    "executeCommandProvider": {"commands": []},
                    "semanticTokensProvider": {"full": true, "legend": {"tokenTypes": tokens::TYPES, "tokenModifiers": []}},
                },
                "serverInfo": {"name": NAME, "version": VERSION},
            }),
            ("shutdown", _) => Value::Null,
            ("textDocument/completion", Some(doc)) => root.map_or(Value::Null, |root| {
                let (number, at) = position(&doc.text);
                complete::complete(nos, &doc.text, root, number, at)
            }),
            ("textDocument/hover", Some(doc)) => root.map_or(Value::Null, |root| {
                let (number, at) = position(&doc.text);
                complete::hover(nos, &doc.text, root, number, at).unwrap_or(Value::Null)
            }),
            ("textDocument/documentSymbol", Some(doc)) => return Ok(outline::symbols(nos, &doc.text)),
            ("textDocument/foldingRange", Some(doc)) => outline::folding(nos, &doc.text),
            ("textDocument/formatting", Some(doc)) => outline::format(nos, &doc.text, &params["options"]),
            ("textDocument/semanticTokens/full", Some(doc)) => json!({"data": tokens::tokens(nos, &doc.text, root)}),
            ("textDocument/semanticTokens/full", None) => json!({"data": []}),
            // A document of another language, or one that is not open.
            ("textDocument/completion" | "textDocument/hover" | "textDocument/documentSymbol" | "textDocument/foldingRange" | "textDocument/formatting", None) => Value::Null,
            _ => return Err((-32601, format!("method not supported: {method}"))),
        };
        Ok(answer.to_string())
    }

    /// Takes a message of the client, and answers it if it is a request.
    fn handle(&mut self, method: &str, message: &Value) {
        let params = &message["params"];
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        match (method, message.get("id")) {
            // A document of another language is not read.
            ("textDocument/didOpen", None) if params["textDocument"]["languageId"] == self.nos.name() => self.update(uri, params["textDocument"]["text"].as_str().unwrap_or("")),
            // The sync is full: the last change is the whole text.
            ("textDocument/didChange", None) if self.docs.contains_key(uri) => {
                if let Some(text) = params["contentChanges"].as_array().and_then(|changes| changes.iter().rev().find_map(|change| change["text"].as_str())) {
                    self.update(uri, text);
                }
            }
            ("textDocument/didClose", None) if self.docs.remove(uri).is_some() => self.notify("textDocument/publishDiagnostics", json!({"uri": uri, "diagnostics": []})),
            // Only a request has an id, and it alone is answered.
            (_, Some(id)) if !method.is_empty() => {
                let answer = match self.request(method, params) {
                    Ok(result) => format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#),
                    Err((code, why)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": why}}).to_string(),
                };
                self.send(&answer);
            }
            _ => {}
        }
    }
}

/// Serves one client until it says `exit` or closes its end.
fn serve(nos: Nos, home: PathBuf, mut input: impl BufRead, out: impl Write) -> io::Result<()> {
    let mut server = Server { nos, home, out, failed: None, docs: HashMap::new(), default_version: String::new(), models: HashMap::new(), dirs: HashMap::new() };
    while let Some(message) = read(&mut input)? {
        let method = message["method"].as_str().unwrap_or("");
        if method == "exit" {
            break;
        }
        // A request that panics is answered too, and the next message is taken.
        if catch_unwind(AssertUnwindSafe(|| server.handle(method, &message))).is_err() {
            if let Some(id) = message.get("id") {
                server.send(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": format!("{method} failed")}}).to_string());
            }
        }
        if let Some(error) = server.failed.take() {
            return Err(error);
        }
    }
    Ok(())
}

fn main() {
    // The VS Code extension asks for the version with one dash.
    let args = std::env::args().map(|arg| if arg == "-version" { "--version".to_owned() } else { arg });
    let cli = <Cli as clap::Parser>::parse_from(args);
    if cli.version {
        println!("{VERSION}");
        return;
    }
    let home = std::env::home_dir().unwrap_or_default().join(".srpls");
    // A command ends with 2 when it could not do what it is for.
    let failed = if cli.command.is_some() { 2 } else { 1 };
    let run: Box<dyn FnOnce() -> io::Result<i32> + Send> = match (cli.command, cli.nos) {
        (Some(Command::Validate { nos, config_file, version, from, json }), _) => {
            let name = config_file.to_string_lossy();
            let named = [(".sros.cfg", Nos::Sros), (".srl.cfg", Nos::Srlinux)].into_iter().find(|(end, _)| name.ends_with(end));
            let Some(nos) = nos.or(named.map(|(_, nos)| nos)) else {
                eprintln!("error: the name of the config does not end in .sros.cfg or .srl.cfg: give --nos");
                std::process::exit(2)
            };
            let options = validate::Options { file: config_file, json, models: from.models(nos, version, home) };
            Box::new(move || Ok(validate::run(&options, &mut io::stdout().lock())))
        }
        (Some(Command::Schema { nos, version, from, json, path }), _) => {
            let models = from.models(nos, version, home);
            // The shell takes the quotes of a key with spaces. A lone argument is a whole path.
            let quoted = |word: &String| if path.len() > 1 && word.contains(' ') { format!("\"{word}\"") } else { word.clone() };
            let path = path.iter().map(quoted).collect::<Vec<_>>().join(" ");
            Box::new(move || look_up(&models, &path, json, &mut io::stdout().lock()).map(|()| 0).map_err(io::Error::other))
        }
        (None, Some(nos)) => Box::new(move || serve(nos, home, io::stdin().lock(), io::stdout().lock()).map(|()| 0)),
        // Without a command, `--nos` is required.
        (None, None) => return,
    };
    // The stack of the main thread is too small for either.
    let ran = std::thread::Builder::new().stack_size(STACK).spawn(run);
    match ran.and_then(|thread| thread.join().unwrap_or_else(|_| Err(io::Error::other("srpls panicked")))) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("srpls: {error}");
            std::process::exit(failed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home with models of the test schema for SR Linux 1.0.0, and none for SR OS.
    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("srpls-test-{}-{name}", std::process::id()));
        let models = home.join("srlinux/yang/srlinux_1.0.0");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("srl_nokia-test.yang"), testing::MODULE).unwrap();
        home
    }

    /// What the server says in a session of these messages.
    fn session(nos: Nos, name: &str, messages: &[Value]) -> Vec<Value> {
        let home = home(name);
        let (mut input, mut output) = (Vec::new(), Vec::new());
        messages.iter().for_each(|message| write(&mut input, &message.to_string()).unwrap());
        serve(nos, home.clone(), input.as_slice(), &mut output).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        let mut output = output.as_slice();
        std::iter::from_fn(|| read(&mut output).unwrap()).collect()
    }

    fn open(uri: &str, text: &str) -> Value {
        json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "languageId": "srlinux", "text": text}}})
    }

    fn command(id: u64, name: &str, arguments: Value) -> Value {
        json!({"id": id, "method": "workspace/executeCommand", "params": {"command": name, "arguments": arguments}})
    }

    const BRACE: &str = "# version=1.0.0\ninterface ethernet-1/1 {\n    admin-state enabel\n    mtu 9000\n    ethernet {\n        port-speed \"100G\"\n    }\n    adm\n}\n";

    #[test]
    fn a_session_checks_completes_and_describes() {
        let at = |line: u64, character: u64| json!({"textDocument": {"uri": "a"}, "position": {"line": line, "character": character}});
        let said = session(
            Nos::Srlinux,
            "session",
            &[
                json!({"id": 1, "method": "initialize", "params": {}}),
                json!({"method": "initialized", "params": {}}),
                open("a", BRACE),
                json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": "other", "languageId": "sros", "text": "x"}}}),
                open("b", "/"),
                json!({"method": "textDocument/didChange", "params": {"textDocument": {"uri": "b"}, "contentChanges": [{"text": "# version=1.0.1\n/interface ethernet-1/1 mtu 1\n"}]}}),
                json!({"id": 2, "method": "textDocument/completion", "params": at(7, 7)}),
                json!({"id": 3, "method": "textDocument/hover", "params": at(2, 6)}),
                json!({"id": 4, "method": "textDocument/documentSymbol", "params": at(0, 0)}),
                json!({"id": 5, "method": "textDocument/foldingRange", "params": at(0, 0)}),
                json!({"id": 6, "method": "textDocument/semanticTokens/full", "params": at(0, 0)}),
                json!({"id": 7, "method": "textDocument/formatting", "params": {"textDocument": {"uri": "a"}, "options": {"tabSize": 2, "insertSpaces": true}}}),
                json!({"id": 8, "method": "textDocument/completion", "params": {"textDocument": {"uri": "other"}, "position": {"line": 0, "character": 0}}}),
                json!({"id": 9, "method": "textDocument/rename", "params": {}}),
                json!({"method": "$/setTrace", "params": {"value": "off"}}),
                json!({"method": "textDocument/didClose", "params": {"textDocument": {"uri": "a"}}}),
                json!({"id": 10, "method": "shutdown"}),
                json!({"method": "exit"}),
                json!({"id": 11, "method": "shutdown"}),
            ],
        );
        let result = |id: u64| &said.iter().find(|answer| answer["id"] == id).expect("no answer")["result"];
        let told = |method: &str, uri: &str| said.iter().filter(|message| message["method"] == method && message["params"]["uri"] == uri).map(|message| message["params"].clone()).collect::<Vec<_>>();

        assert_eq!(result(1)["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"][6], "comment");
        assert_eq!(result(1)["serverInfo"], json!({"name": NAME, "version": VERSION}));
        assert_eq!(told("srpls/formatDetected", "a"), [json!({"uri": "a", "format": "brace"})]);
        assert_eq!(told("srpls/versionDetected", "a"), [json!({"uri": "a", "version": "1.0.0", "platform": "7220-IXR-D2L", "format": "brace", "modelsLoaded": true})]);
        let diagnostics = &told("textDocument/publishDiagnostics", "a")[0]["diagnostics"];
        assert_eq!(diagnostics[0], json!({"range": {"start": {"line": 2, "character": 16}, "end": {"line": 2, "character": 22}}, "severity": 1, "source": NAME, "message": "Invalid value 'enabel'; expected one of: disable, enable"}));
        assert_eq!(diagnostics.as_array().unwrap().len(), 2);
        // The document of another language is not read.
        assert_eq!((told("srpls/formatDetected", "other"), result(8)), (vec![], &Value::Null));
        // The models of the nearest version stand in, and the client is asked for the right ones.
        assert_eq!(told("srpls/versionDetected", "b").last().unwrap(), &json!({"uri": "b", "version": "1.0.1", "platform": "7220-IXR-D2L", "format": "flat", "modelsLoaded": true, "loadedVersion": "1.0.0"}));
        assert_eq!(told("srpls/modelsNotFound", "b"), [json!({"uri": "b", "version": "1.0.1"})]);
        assert_eq!(told("textDocument/publishDiagnostics", "b").last().unwrap()["diagnostics"][0]["message"], "Value '1' is out of range for uint16 (1500..9500)");
        assert!(said.iter().any(|message| message["method"] == "workspace/semanticTokens/refresh"));

        assert_eq!(result(2)[0]["label"], "admin-state");
        assert!(result(3)["contents"]["value"].as_str().unwrap().starts_with("**admin-state** — *leaf (enumeration)*"), "{}", result(3));
        assert_eq!((&result(4)[0]["name"], &result(5)[0]), (&json!("interface ethernet-1/1"), &json!({"startLine": 1, "endLine": 8})));
        assert_eq!(result(6)["data"].as_array().unwrap()[..5], [0, 0, 15, 6, 0]);
        assert!(result(7)[0]["newText"].as_str().unwrap().contains("\n  ethernet {\n    port-speed"));
        assert_eq!(said.iter().find(|answer| answer["id"] == 9).unwrap()["error"], json!({"code": -32601, "message": "method not supported: textDocument/rename"}));
        assert_eq!(told("textDocument/publishDiagnostics", "a").last().unwrap()["diagnostics"], json!([]));
        assert!(result(10).is_null() && !said.iter().any(|answer| answer["id"] == 11));
    }

    #[test]
    fn commands_convert_and_find() {
        let flat = "# version=1.0.0\n/interface ethernet-1/1 mtu 9000\n/interface ethernet-1/1 ethernet port-speed \"100G\"\n";
        let said = session(
            Nos::Srlinux,
            "commands",
            &[
                open("a", flat),
                command(1, "srpls.convert", json!(["a", flat, 2])),
                command(2, "srpls.knownPlatforms", json!([])),
                command(3, "srpls.setVersion", json!(["a", "2.0.0"])),
                command(4, "srpls.setPlatform", json!(["a", "7220-IXR-D3"])),
                command(5, "srpls.nearestVersion", json!(["25.10.3", ["25.10.1", "25.10.2", "25.10.4", 7]])),
                command(6, "srpls.gotoPath", json!(["a", flat, "/interface ethernet-1/1 ETHERNET port-speed"])),
                command(7, "srpls.gotoPath", json!(["a", flat, "interface ethernet-1/1 bogus"])),
                command(8, "srpls.documentPaths", json!(["a", flat])),
                json!({"id": 9, "method": "srpls/model", "params": {"textDocument": {"uri": "a"}}}),
                command(10, "srpls.classicToMd", json!(["configure\nexit all"])),
                command(11, "srpls.convert", json!(["nope", flat])),
                command(12, "srpls.convert", json!(["a"])),
                command(13, "srpls.setDefaultVersion", json!(["1.0.0"])),
                open("b", "interface x {\n}\n"),
                command(14, "srpls.reloadVersion", json!(["b"])),
            ],
        );
        let answer = |id: u64| said.iter().find(|answer| answer["id"] == id).expect("no answer");
        let result = |id: u64| &answer(id)["result"];
        let brace = "# version=1.0.0\ninterface ethernet-1/1 {\n    mtu 9000\n    ethernet {\n        port-speed \"100G\"\n    }\n}\n";
        assert_eq!(result(1), &json!({"content": brace, "cursorLine": 4}));
        assert!(result(2).as_array().unwrap().contains(&json!("7220-IXR-D2L")));
        assert_eq!(result(3).as_str().unwrap().lines().next(), Some("# version=2.0.0"));
        assert_eq!(result(4).as_str().unwrap().lines().next(), Some("# version=1.0.0 platform=7220-IXR-D3"));
        assert_eq!(result(5), "25.10.2");
        assert_eq!((result(6), result(7)), (&json!({"line": 2, "exact": true}), &json!({"line": 1, "exact": false})));
        assert_eq!(result(8)[1], json!({"line": 2, "path": "/interface ethernet-1/1 ethernet port-speed"}));
        assert_eq!((&result(9)["nos"], &result(9)["modelled"]), (&json!("srlinux"), &json!(true)));
        assert_eq!(answer(10)["error"], json!({"code": -32600, "message": "unknown command: srpls.classicToMd"}));
        assert_eq!(answer(11)["error"]["message"], "no language found for URI");
        assert_eq!(answer(12)["error"]["message"], "convert requires [uri, content]");
        // A document that names no version is read with the default one, and again when asked.
        let versions: Vec<&Value> = said.iter().filter(|message| message["method"] == "srpls/versionDetected" && message["params"]["uri"] == "b").collect();
        assert_eq!((versions.len(), &versions[0]["params"]["version"], &versions[1]["params"]["modelsLoaded"]), (2, &json!("1.0.0"), &json!(true)));
    }

    /// The requests for what a document means read it as it is now.
    #[test]
    fn views_are_of_the_open_document() {
        let ask = |id: u64, view: &str, uri: &str| json!({"id": id, "method": format!("srpls/{view}"), "params": {"textDocument": {"uri": uri}}});
        let acl = "# version=1.0.0\nacl {\n    acl-filter x type ipv4 {\n        entry 1 {\n            action {\n                drop {\n                }\n            }\n        }\n    }\n}\n";
        let said = session(
            Nos::Srlinux,
            "views",
            &[
                open("a", BRACE),
                ask(1, "model", "a"),
                ask(3, "model", "nope"),
                json!({"method": "textDocument/didChange", "params": {"textDocument": {"uri": "a"}, "contentChanges": [{"text": acl}]}}),
                ask(4, "model", "a"),
                open("b", "# version=1.0.0\n"),
                ask(6, "model", "b"),
                ask(7, "other", "a"),
            ],
        );
        let answer = |id: u64| said.iter().find(|answer| answer["id"] == id).expect("no answer");
        let result = |id: u64| &answer(id)["result"];
        assert_eq!(result(1)["filters"], json!({}));
        assert_eq!(result(3), &Value::Null);
        assert_eq!(result(4)["filters"]["acl-filter x type ipv4"]["entries"][0]["outcome"], "reject");
        assert_eq!((&result(6)["modelled"], &result(6)["lines"]), (&json!(true), &json!([])));
        assert_eq!(answer(7)["error"]["code"], -32601);
    }

    /// State paths are asked for by config path. The entries are those of the open document.
    #[test]
    fn state_is_asked_for_by_path() {
        let text = "# version=1.0.0\ninterface ethernet-1/1 {\n    mtu 9000\n    subinterface 1 vlan 10 {\n    }\n}\n";
        let said = session(
            Nos::Srlinux,
            "state",
            &[
                open("a", text),
                command(1, "srpls.pathAt", json!(["a", 2])),
                command(2, "srpls.pathAt", json!(["a", 4])),
                command(3, "srpls.pathAt", json!(["a", 0])),
                command(4, "srpls.statePaths", json!(["a", "/interface ethernet-1/1"])),
                command(5, "srpls.stateLeaf", json!(["a", "/interface[name=ethernet-1/1]/oper-state"])),
                command(6, "srpls.statePaths", json!(["nope", "/interface ethernet-1/1"])),
            ],
        );
        let answer = |id: u64| said.iter().find(|answer| answer["id"] == id).expect("no answer");
        assert_eq!([1, 2, 3].map(|id| answer(id)["result"].clone()), [json!("/interface ethernet-1/1"), json!("/interface ethernet-1/1 subinterface 1 vlan 10"), Value::Null]);
        // What is configuration is no state.
        assert_eq!(
            answer(4)["result"],
            json!([
                {"path": "/interface[name=ethernet-1/1]/oper-state", "type": "string"},
                {"path": "/interface[name=ethernet-1/1]/subinterface[index=*][vlan=*]/in-packets", "type": "uint64"},
                {"path": "/interface[name=ethernet-1/1]/subinterface[index=1][vlan=10]/in-packets", "type": "uint64"},
            ])
        );
        assert_eq!(answer(5)["result"]["type"]["base"], "string");
        assert_eq!(answer(6)["error"]["message"], "no language found for URI");
    }

    /// Every line in an object has its path: those of a long list or text, blank ones and comments too.
    #[test]
    fn every_line_has_the_path_that_it_is_in() {
        let brace = "configure {\n    port 1/1/1 {\n        description \"a\n\n        b\"\n        policy [\n            \"x\"\n        ]\n\n        # note\n    }\n}\n\n";
        let flat = "/configure port 1/1/1 description \"a\nb\"\n\n";
        let open = |uri: &str, text: &str| json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "languageId": "sros", "text": text}}});
        let mut said = vec![open("b", brace), open("f", flat)];
        said.extend((0..13).map(|line| command(line, "srpls.pathAt", json!(["b", line]))));
        said.extend((0..3).map(|line| command(20 + line, "srpls.pathAt", json!(["f", line]))));
        let said = session(Nos::Sros, "paths", &said);
        let path = |id: u64| said.iter().find(|answer| answer["id"] == id).expect("no answer")["result"].clone();
        assert!((1..=10).all(|line| path(line) == "/configure port 1/1/1"), "{:?}", (1..=10).map(path).collect::<Vec<_>>());
        assert_eq!([path(0), path(11), path(12)], [Value::Null, Value::Null, Value::Null]);
        assert_eq!([path(20), path(21), path(22)], [json!("/configure port 1/1/1"), json!("/configure port 1/1/1"), Value::Null]);
    }

    /// A line may open several blocks: a blank one is in the innermost.
    #[test]
    fn a_blank_line_is_in_the_innermost_block() {
        let text = "interface ethernet-1/1 subinterface 1 vlan 10 {\n\n}\n";
        let said = session(Nos::Srlinux, "innermost", &[open("a", &format!("# version=1.0.0\n{text}")), command(1, "srpls.pathAt", json!(["a", 2]))]);
        assert_eq!(said.iter().find(|answer| answer["id"] == 1).expect("no answer")["result"], "/interface ethernet-1/1 subinterface 1 vlan 10");
    }

    #[test]
    fn sros_commands_convert_classic() {
        let classic = "configure\n    system\n        name \"r1\"\n    exit\nexit all\n";
        let said = session(
            Nos::Sros,
            "sros",
            &[
                command(1, "srpls.classicToMd", json!([classic])),
                command(2, "srpls.classicToMd", json!(["/configure system name \"r1\"\n"])),
                json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": "p", "languageId": "sros", "text": "configure\n    port 1/1/1\n        shutdown\n    exit\nexit all\n"}}}),
                json!({"id": 3, "method": "srpls/model", "params": {"textDocument": {"uri": "p"}}}),
                command(4, "srpls.statePaths", json!(["p", "/configure port 1/1/1"])),
                command(6, "srpls.pathAt", json!(["p", 1])),
                command(5, "srpls.knownPlatforms", json!([])),
            ],
        );
        let answer = |id: u64| said.iter().find(|answer| answer["id"] == id).expect("no answer");
        // There are no models of SR OS: the config is left flat.
        assert_eq!(answer(1)["result"], json!({"content": "/configure system name \"r1\"\n", "unconverted": 0, "flat": true}));
        assert_eq!(answer(2)["error"]["message"], "not a classic CLI config");
        assert_eq!(answer(3)["result"]["ports"]["1/1/1"]["state"], "down");
        // The classic CLI has no state paths.
        assert_eq!(answer(4)["error"]["message"], "state paths are for MD-CLI configs");
        assert_eq!(answer(6)["result"], Value::Null);
        assert_eq!(answer(5)["result"], json!([]));
    }

    /// The next of a fixed run of numbers, so that a failure comes again in every run.
    fn next(seed: &mut u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed as usize
    }

    /// The text with up to four pieces put in, cut out or doubled.
    fn damaged(text: &str, seed: &mut u64) -> String {
        const PIECES: [&str; 14] = ["{", "}", "[", "]", "\"", "\n", "\r\n", " ", "\t", "/", "#", "é", "exit", "configure"];
        let boundary = |text: &str, mut at: usize| {
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let mut text = text.to_owned();
        for _ in 0..1 + next(seed) % 4 {
            let from = boundary(&text, next(seed) % (text.len() + 1));
            let to = boundary(&text, (from + next(seed) % 24).min(text.len()));
            match next(seed) % 3 {
                0 => text.insert_str(from, PIECES[next(seed) % PIECES.len()]),
                1 => text.replace_range(from..to, ""),
                _ => {
                    let again = text[from..to].to_owned();
                    text.insert_str(from, &again);
                }
            }
        }
        text
    }

    #[test]
    fn nothing_panics_on_a_damaged_document() {
        const ROUNDS: usize = 400;
        let srlinux = [
            BRACE,
            "# version=1.0.0 platform=7220-IXR-D3L\ninterface ethernet-1/1 {\n    description \"two\nlines é\"\n    ratio 1.25\n    ethernet {\n        lanes [\n            1\n            2\n        ]\n    }\n    subinterface 1 vlan 10 {\n    }\n}\ninterface lag1 {\n    flag true\n}\n",
            "# version=1.0.0\n/interface ethernet-1/1 mtu 9000\n/interface ethernet-1/1 ethernet port-speed \"100G\"\nset / interface ethernet-1/2 subinterface 1 vlan 10\n",
        ];
        let sros = [
            "configure {\n    system {\n        name \"r1\"\n    }\n    port 1/1/1 {\n        description \"to [r2]\"\n        ethernet {\n            lanes [\n                1\n                2\n            ]\n        }\n    }\n}\n",
            "/configure system name \"r1\"\n/configure port 1/1/1 admin-state enable\n",
            "configure\n    system\n        name \"r1\"\n    exit\n    port 1/1/1\n        description \"to r2\"\n        ethernet\n            mtu 9000\n        exit\n        no shutdown\n    exit\nexit all\n",
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        for (nos, name, texts) in [(Nos::Srlinux, "damaged-srlinux", srlinux), (Nos::Sros, "damaged-sros", sros)] {
            let home = home(name);
            let mut server = Server { nos, home: home.clone(), out: io::sink(), failed: None, docs: HashMap::new(), default_version: String::new(), models: HashMap::new(), dirs: HashMap::new() };
            for round in 0..ROUNDS {
                let text = damaged(texts[round % texts.len()], &mut seed);
                let (line, character) = (next(&mut seed) % 20, next(&mut seed) % 50);
                let at = json!({"textDocument": {"uri": "a"}, "position": {"line": line, "character": character}});
                let mut messages = vec![json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": "a", "languageId": nos.name(), "text": text}}})];
                let requests = ["completion", "hover", "documentSymbol", "foldingRange", "semanticTokens/full", "formatting"];
                messages.extend(requests.map(|method| json!({"id": 1, "method": format!("textDocument/{method}"), "params": at})));
                let commands = [("convert", json!(["a", text, line])), ("documentPaths", json!(["a", text])), ("gotoPath", json!(["a", text, "/interface ethernet-1/1 mtu"])), ("classicToMd", json!([text])), ("statePaths", json!(["a", "/interface ethernet-1/1"])), ("pathAt", json!(["a", line]))];
                messages.extend(commands.map(|(name, arguments)| command(1, &format!("srpls.{name}"), arguments)));
                for message in &messages {
                    let method = message["method"].as_str().unwrap();
                    let handled = catch_unwind(AssertUnwindSafe(|| server.handle(method, message)));
                    assert!(handled.is_ok(), "{} panicked on {text:?}", message["params"]["command"].as_str().unwrap_or(method));
                }
            }
            std::fs::remove_dir_all(&home).unwrap();
        }
    }

    /// Nor do the requests for what one means, which follow its references.
    #[test]
    fn no_view_panics_on_a_damaged_document() {
        const ROUNDS: usize = 300;
        let sros = [include_str!("../tests/configs/sros/valid-brace.sros.cfg"), include_str!("../tests/configs/sros/valid-flat.sros.cfg"), include_str!("../tests/configs/sros/valid-classic.sros.cfg")];
        let srlinux = [include_str!("../tests/configs/srlinux/valid-brace.srl.cfg"), include_str!("../tests/configs/srlinux/valid-flat.srl.cfg"), BRACE];
        let mut seed = 0x2545_F491_4F6C_DD1D;
        for (nos, texts) in [(Nos::Srlinux, srlinux), (Nos::Sros, sros)] {
            let schema = testing::schema();
            for round in 0..ROUNDS {
                let text = damaged(texts[round % texts.len()], &mut seed);
                let root = (round % 2 == 0).then(|| schema.root());
                let read = catch_unwind(AssertUnwindSafe(|| {
                    let tree = tree::Tree::new(nos, &text, root);
                    json!(model::model(&tree)).to_string().len()
                }));
                assert!(read.is_ok(), "panicked on {text:?}");
            }
        }
    }

    #[test]
    fn positions_are_counted_in_utf16() {
        // `é` is two bytes and one unit, `😀` is four bytes and two units.
        let line = "é😀x";
        assert_eq!([0, 1, 2, 3, 4, 9].map(|character| byte_at(line, character)), [0, 2, 2, 6, 7, 7]);
        assert_eq!(range(line, 3, 2, 6), json!({"start": {"line": 3, "character": 1}, "end": {"line": 3, "character": 3}}));
        // A byte that is in a character or past the line gives the end of the line.
        assert_eq!(range(line, 0, 3, 99)["start"]["character"], 4);
    }
}
