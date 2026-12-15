//! The commands of `workspace/executeCommand`, which the client calls by name.

use serde_json::{json, Value};
use std::io::Write;

use crate::lang::{line_at, tokens, Format, Line, Nos};
use crate::{classic_md, convert, inventory, srlinux, state, version, Server};

const URI: &str = "first argument must be a URI string";
const CONTENT: &str = "second argument must be content string";
const NOT_OPEN: &str = "no language found for URI";

/// The argument at a place, which has to be a string, or else this error.
fn string<'a>(args: &'a [Value], at: usize, or: &str) -> Result<&'a str, String> {
    args.get(at).and_then(Value::as_str).ok_or_else(|| or.to_owned())
}

impl<W: Write> Server<W> {
    /// Runs a command with its arguments, and gives its result.
    pub fn command(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let nos = self.nos;
        let short = name.strip_prefix("srpls.").unwrap_or("");
        // Says which arguments a command takes, when some are not there.
        let needs = |count: usize, which: &str| if args.len() < count { Err(format!("{short} requires {which}")) } else { Ok(()) };
        match (short, nos) {
            ("convert", _) => {
                needs(2, "[uri, content]")?;
                let (uri, content) = (string(args, 0, URI)?, string(args, 1, CONTENT)?);
                let model = self.docs.get(uri).map(|_| self.model_of(uri)).ok_or(NOT_OPEN)?;
                let root = model.as_ref().map(|model| model.schema.root());
                // The path of the line that the cursor is on, or of the nearest one above it.
                let cursor = args.get(2).and_then(Value::as_f64).filter(|line| *line >= 0.0).map(|line| line as usize);
                let parsed = nos.parse(content, root);
                let path = cursor.and_then(|cursor| parsed.iter().rev().find(|line| line.number <= cursor)).map(|line| &line.tokens);
                let converted = match nos.format(content) {
                    Format::Flat => convert::unflatten(nos, content, root),
                    Format::Brace => convert::flatten(nos, content),
                    Format::Classic => return Err("unknown format".to_owned()),
                };
                // The cursor goes to the first line of the same path.
                let same = |path: &Vec<&str>| nos.parse(&converted, root).iter().find(|line| line.tokens == *path).map(|line| line.number);
                let line = path.filter(|path| !path.is_empty()).and_then(same).unwrap_or(0);
                Ok(json!({"content": converted, "cursorLine": line}))
            }
            ("knownPlatforms", Nos::Srlinux) => Ok(json!(srlinux::names())),
            ("knownPlatforms", Nos::Sros) => Ok(json!([])),
            ("setVersion" | "setPlatform", _) => {
                needs(2, "[uri, value]")?;
                let (uri, value) = (string(args, 0, URI)?, string(args, 1, "second argument must be a value string")?);
                let doc = self.docs.get(uri).ok_or(NOT_OPEN)?;
                Ok(json!(nos.with_directive(&doc.text, if short == "setVersion" { "version" } else { "platform" }, value)))
            }
            // The models of the version are there since the document was read: it is read again.
            ("reloadVersion", _) => {
                needs(1, "[uri]")?;
                let uri = string(args, 0, URI)?;
                let doc = self.docs.get_mut(uri).ok_or(NOT_OPEN)?;
                (doc.version, doc.told_classic) = (String::new(), None);
                if !doc.text.is_empty() {
                    self.detect(uri);
                }
                Ok(Value::Null)
            }
            ("setDefaultVersion", _) => {
                needs(1, "[version]")?;
                string(args, 0, "first argument must be a version string")?.clone_into(&mut self.default_version);
                let without: Vec<String> = self.docs.iter().filter(|(_, doc)| doc.version.is_empty()).map(|(uri, _)| uri.clone()).collect();
                without.iter().for_each(|uri| self.detect(uri));
                Ok(Value::Null)
            }
            ("nearestVersion", _) => {
                needs(2, "[requested, candidates]")?;
                let requested = string(args, 0, "first argument must be a version string")?;
                let candidates = args[1].as_array().ok_or("second argument must be an array of version strings")?;
                Ok(json!(version::nearest(requested, candidates.iter().filter_map(Value::as_str)).unwrap_or("")))
            }
            ("gotoPath", _) => {
                needs(3, "[uri, content, pathString]")?;
                let (uri, content, path) = (string(args, 0, URI)?, string(args, 1, CONTENT)?, string(args, 2, "third argument must be a path string")?);
                let model = self.docs.get(uri).map(|_| self.model_of(uri)).ok_or(NOT_OPEN)?;
                let path = path.trim();
                let wanted = tokens(path.strip_prefix('/').unwrap_or(path));
                if wanted.is_empty() {
                    return Ok(Value::Null);
                }
                let parsed = nos.parse(content, model.as_ref().map(|model| model.schema.root()));
                // How many tokens at the start of a line are those of the path, in any case.
                let matched = |line: &Line| line.tokens.iter().zip(&wanted).take_while(|(has, wants)| has.eq_ignore_ascii_case(wants)).count();
                // The line of the path itself, or else the first one that is furthest along it.
                let exact = parsed.iter().find(|line| line.tokens.len() == wanted.len() && matched(line) == wanted.len());
                let nearest = || parsed.iter().rev().max_by_key(|line| matched(line)).filter(|line| matched(line) > 0);
                let line = exact.or_else(nearest).map_or(-1, |line| line.number as i64);
                Ok(json!({"line": line, "exact": exact.is_some()}))
            }
            ("documentPaths", _) => {
                needs(2, "[uri, content]")?;
                let (uri, content) = (string(args, 0, URI)?, string(args, 1, CONTENT)?);
                let model = self.docs.get(uri).map(|_| self.model_of(uri)).ok_or(NOT_OPEN)?;
                let parsed = nos.parse(content, model.as_ref().map(|model| model.schema.root()));
                let path = |line: &Line| json!({"line": line.number, "path": format!("/{}", line.tokens.join(" "))});
                Ok(parsed.iter().filter(|line| !line.tokens.is_empty()).map(path).collect())
            }
            ("inventory", _) => {
                needs(2, "[uri, content]")?;
                let (uri, content) = (args[0].as_str().unwrap_or(""), args[1].as_str().unwrap_or(""));
                // The request may come before the document is opened: its language is then the
                // last argument.
                let ours = self.docs.contains_key(uri) || (args.len() > 2 && args[args.len() - 1] == nos.name());
                Ok(if ours && nos == Nos::Sros { inventory::inventory(content) } else { Value::Null })
            }
            ("classicToMd", Nos::Sros) => {
                needs(1, "[content]")?;
                let content = string(args, 0, "first argument must be content string")?;
                if nos.format(content) != Format::Classic {
                    return Err("not a classic CLI config".to_owned());
                }
                let (flat, unconverted) = classic_md::convert(nos, content);
                // Without a model the keys of a list are not told from what is under them: the
                // config is left flat.
                let model = self.nearest_model(&nos.version(content));
                let content = match &model {
                    Some(model) => convert::unflatten(nos, &flat, Some(model.schema.root())),
                    None => flat,
                };
                Ok(json!({"content": content, "unconverted": unconverted, "flat": model.is_none()}))
            }
            ("statePaths", Nos::Sros) => {
                needs(3, "[uri, content, line]")?;
                let (uri, content) = (args[0].as_str().unwrap_or(""), args[1].as_str().unwrap_or(""));
                let number = args[2].as_f64().ok_or("third argument must be a line number")? as usize;
                if nos.format(content) == Format::Classic {
                    return Err("state paths are for MD-CLI configs".to_owned());
                }
                let version = self.docs.get(uri).map_or(String::new(), |doc| doc.version.clone());
                let model = self.nearest_model(&version).ok_or("no SR OS YANG models")?;
                let state = model.state(nos).and_then(|schema| schema.root().child("state")).ok_or("no state model")?;
                let parsed = nos.parse(content, Some(model.schema.root()));
                let line = line_at(&parsed, number).filter(|line| !line.tokens.is_empty()).ok_or("no config path on this line")?;
                // A flat line names its object by one of its leaves.
                let object = &line.tokens[..line.tokens.len() - usize::from(!line.leaf_name.is_empty())];
                // The paths in the object, for the list entries that it has.
                let below: Vec<&[&str]> = parsed.iter().map(|line| &line.tokens[..]).filter(|path| path.len() > object.len() && path.starts_with(object)).collect();
                state::paths(state, object, &below)
            }
            ("stateLeaf", Nos::Sros) => {
                needs(2, "[uri, path]")?;
                let (uri, path) = (args[0].as_str().unwrap_or(""), args[1].as_str().unwrap_or(""));
                let version = self.docs.get(uri).map_or(String::new(), |doc| doc.version.clone());
                let model = self.nearest_model(&version).ok_or("no SR OS YANG models")?;
                state::leaf(model.state(nos).ok_or("no state model")?.root(), path)
            }
            _ => Err(format!("unknown command: {name}")),
        }
    }
}
