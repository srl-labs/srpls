//! A language server for Nokia SR Linux and SR OS configs, over stdio.
//!
//!     srpls --nos <srlinux|sros>
//!
//! The YANG models of a version are in `~/.srpls/<nos>/yang/<prefix><version>`, where the client
//! puts them. A document names its version in its first lines.
//!
//! Every message is answered before the next is read.

mod check;
mod classic;
mod classic_md;
mod commands;
mod complete;
mod convert;
mod inventory;
mod lang;
mod outline;
mod srlinux;
mod state;
#[cfg(test)]
mod testing;
mod tokens;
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

/// The models of one directory.
struct Model {
    /// The configuration, which documents are written against.
    schema: Schema,
    dir: PathBuf,
    /// The state of SR OS, which is read when first asked for. `None` if it cannot be.
    state: OnceCell<Option<Schema>>,
}

impl Model {
    fn state(&self, nos: Nos) -> Option<&Schema> {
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
                let schema = match Modules::load_dir(dir, nos.skip_dirs()) {
                    Ok(modules) => modules.compile(|module| nos.is_root(module)),
                    Err(error) => {
                        eprintln!("srpls: failed to load YANG models: {error}");
                        return None;
                    }
                };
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The value of a flag, which is written `--nos sros` or `--nos=sros`, with one dash or two.
    let flag = |name: &str| {
        args.iter().enumerate().find_map(|(at, arg)| {
            let rest = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-'))?.strip_prefix(name)?;
            match rest.strip_prefix('=') {
                Some(value) => Some(value.to_owned()),
                None => rest.is_empty().then(|| args.get(at + 1).cloned().unwrap_or_default()),
            }
        })
    };
    if flag("version").is_some() {
        println!("{VERSION}");
        return;
    }
    let Some(name) = flag("nos") else {
        eprintln!("required flag: --nos\nusage: srpls --nos <srlinux|sros>\n       srpls --version");
        std::process::exit(1);
    };
    let Some(nos) = Nos::named(&name) else {
        eprintln!("unknown NOS: {name}");
        std::process::exit(1);
    };
    let home = std::env::home_dir().unwrap_or_default().join(".srpls");
    let serving = std::thread::Builder::new().stack_size(STACK).spawn(move || serve(nos, home, io::stdin().lock(), io::stdout().lock()));
    let served = serving.and_then(|thread| thread.join().unwrap_or_else(|_| Err(io::Error::other("the server panicked"))));
    if let Err(error) = served {
        eprintln!("srpls: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the server says in a session of these messages, with models of the test schema
    /// for SR Linux 1.0.0 and none for SR OS.
    fn session(nos: Nos, name: &str, messages: &[Value]) -> Vec<Value> {
        let home = std::env::temp_dir().join(format!("srpls-test-{}-{name}", std::process::id()));
        let models = home.join("srlinux/yang/srlinux_1.0.0");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("srl_nokia-test.yang"), testing::MODULE).unwrap();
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
                command(9, "srpls.inventory", json!(["a", flat])),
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
        assert_eq!(result(9), &Value::Null);
        assert_eq!(answer(10)["error"], json!({"code": -32600, "message": "unknown command: srpls.classicToMd"}));
        assert_eq!(answer(11)["error"]["message"], "no language found for URI");
        assert_eq!(answer(12)["error"]["message"], "convert requires [uri, content]");
        // A document that names no version is read with the default one, and again when asked.
        let versions: Vec<&Value> = said.iter().filter(|message| message["method"] == "srpls/versionDetected" && message["params"]["uri"] == "b").collect();
        assert_eq!((versions.len(), &versions[0]["params"]["version"], &versions[1]["params"]["modelsLoaded"]), (2, &json!("1.0.0"), &json!(true)));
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
                command(3, "srpls.inventory", json!(["x", "configure\n    port 1/1/1\n        shutdown\n    exit\nexit all\n", "sros"])),
                command(4, "srpls.statePaths", json!(["x", "/configure port 1/1/1", 0])),
                command(5, "srpls.knownPlatforms", json!([])),
            ],
        );
        let answer = |id: u64| said.iter().find(|answer| answer["id"] == id).expect("no answer");
        // There are no models of SR OS: the config is left flat.
        assert_eq!(answer(1)["result"], json!({"content": "/configure system name \"r1\"\n", "unconverted": 0, "flat": true}));
        assert_eq!(answer(2)["error"]["message"], "not a classic CLI config");
        assert_eq!(answer(3)["result"][0]["children"][0]["children"][0]["children"][0]["label"], "1/1/1");
        assert_eq!(answer(4)["error"]["message"], "no SR OS YANG models");
        assert_eq!(answer(5)["result"], json!([]));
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
