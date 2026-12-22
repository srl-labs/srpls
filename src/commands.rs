//! The commands of `workspace/executeCommand`, which the client calls by name.

use serde_json::{json, Value};
use std::io::Write;

use crate::lang::{tokens, unquoted, Format, Line, Nos};
use crate::tree::{Block, Tree};
use crate::{classic_md, convert, srlinux, state, version, Server};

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
            // The config path of the block that a line of the document is in, or is a setting of.
            ("pathAt", _) => {
                needs(2, "[uri, line]")?;
                let uri = string(args, 0, URI)?;
                let number = args[1].as_u64().ok_or("second argument must be a line number")? as usize;
                let (doc, model) = (self.docs.get(uri).ok_or(NOT_OPEN)?, self.model_of(uri));
                let tree = Tree::new(nos, &doc.text, model.as_ref().map(|model| model.schema.root()));
                // Of the blocks on one line, the last is the innermost.
                let named = tree.lines().filter(|(line, _)| *line == number).last().map(|(_, block)| block);
                // A blank line or a comment is in the smallest block around it, and of those that one
                // line opens (`protocols bgp {`) in the innermost, which comes last.
                let around = || {
                    let spans = |block: &Block| (block.range().line..=block.range().end_line).contains(&number);
                    tree.all().filter(spans).min_by_key(|block| (block.range().end_line - block.range().line, std::cmp::Reverse(block.id)))
                };
                Ok(json!(named.or_else(around).and_then(Block::config_path)))
            }
            ("statePaths", _) => {
                needs(2, "[uri, path]")?;
                let (uri, path) = (string(args, 0, URI)?, string(args, 1, "second argument must be a config path")?);
                let version = self.docs.get(uri).ok_or(NOT_OPEN)?.version.clone();
                if nos.format(&self.docs[uri].text) == Format::Classic {
                    return Err("state paths are for MD-CLI configs".to_owned());
                }
                let model = self.nearest_model(&version).ok_or("no YANG models")?;
                let state = model.state(nos).ok_or("no state model")?;
                let object = tokens(path.strip_prefix('/').unwrap_or(path));
                let parsed = nos.parse(&self.docs[uri].text, Some(model.schema.root()));
                // The paths in the object, for the list entries that it has.
                let inside = |path: &&[&str]| path.len() > object.len() && path.iter().zip(&object).all(|(a, b)| unquoted(a) == unquoted(b));
                let below: Vec<&[&str]> = parsed.iter().map(|line| &line.tokens[..]).filter(inside).collect();
                state::paths(nos, state.root(), &object, &below)
            }
            ("stateLeaf", _) => {
                needs(2, "[uri, path]")?;
                let (uri, path) = (string(args, 0, URI)?, string(args, 1, "second argument must be a state path")?);
                let version = self.docs.get(uri).ok_or(NOT_OPEN)?.version.clone();
                let model = self.nearest_model(&version).ok_or("no YANG models")?;
                state::leaf(model.state(nos).ok_or("no state model")?.root(), path)
            }
            _ => Err(format!("unknown command: {name}")),
        }
    }
}
