//! What is known of the SR Linux platforms: their interfaces, and drawings of their front panels.

use regex::Regex;
use std::sync::LazyLock;

// INTERFACES and CHASSIS: the name and the text of each file in `srlinux/interfaces` and
// `srlinux/chassis`.
include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// The platform of a document that names none, or one that is not known.
const DEFAULT: &str = "7220-IXR-D2L";

const HIGHLIGHT: &str = "#005aff";

static PLATFORM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)platform\s*=\s*(\S+)").unwrap());
/// A front-panel port, `ethernet-<slot>/<port>`, and after it the number of a breakout port.
static PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(ethernet-[0-9]+/[0-9]+)(?:/[0-9]+)?$").unwrap());
/// The attributes that say how a port is drawn.
static DRAWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\s(?:style|fill|opacity)="[^"]*""#).unwrap());

struct Platform {
    name: String,
    /// The name it has in a containerlab topology, as in `ixr-d2l`.
    short: String,
    interfaces: Vec<String>,
}

/// The platforms, sorted by name.
static PLATFORMS: LazyLock<Vec<Platform>> = LazyLock::new(|| {
    let read = |json: &str| {
        let data: serde_json::Value = serde_json::from_str(json).ok()?;
        let text = |key: &str| data[key].as_str().unwrap_or("").to_owned();
        let interfaces = data["interfaces"].as_array()?.iter().filter_map(|name| Some(name.as_str()?.to_owned())).collect();
        Some(Platform { name: text("platform"), short: text("shortname"), interfaces }).filter(|platform| !platform.name.is_empty())
    };
    let mut platforms: Vec<Platform> = INTERFACES.iter().filter_map(|(_, json)| read(json)).collect();
    platforms.sort_by(|a, b| a.name.cmp(&b.name));
    platforms
});

fn find(name: &str) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|platform| platform.name == name)
}

pub fn names() -> Vec<&'static str> {
    PLATFORMS.iter().map(|platform| platform.name.as_str()).collect()
}

/// The platform a document is for: what a comment in its first five lines says after
/// `platform=`, by its name or its short name.
pub fn platform(text: &str) -> &'static str {
    let comments = text.split('\n').take(5).map(str::trim).filter(|line| ["#", "//", "!"].iter().any(|prefix| line.starts_with(prefix)));
    let Some(found) = comments.filter_map(|line| PLATFORM.captures(line)).next() else { return DEFAULT };
    let named = |platform: &&Platform| platform.name.eq_ignore_ascii_case(&found[1]) || (!platform.short.is_empty() && platform.short.eq_ignore_ascii_case(&found[1]));
    PLATFORMS.iter().find(named).map_or(DEFAULT, |platform| &platform.name)
}

/// The interfaces of a platform, or else of the default one.
pub fn interfaces(platform: &str) -> &'static [String] {
    find(platform).or_else(|| find(DEFAULT)).map_or(&[], |platform| &platform.interfaces)
}

/// Whether an interface is a front-panel port that the platform does not have. A breakout port
/// is there when its connector is. `system0`, loopbacks, IRBs and LAGs are on every platform.
pub fn lacks(platform: &str, interface: &str) -> bool {
    PORT.captures(interface).is_some_and(|port| !interfaces(platform).iter().any(|known| *known == port[1]))
}

/// A drawing of the front panel of the document's platform with the port of `interface` lit, as
/// a Markdown image. Nothing for a platform without a drawing, or for what is no port.
pub fn front_panel(interface: &str, text: &str) -> Option<String> {
    let port = if interface.starts_with("mgmt") {
        interface.to_owned()
    } else {
        // The ports are numbered as the last part of the name: `ethernet-1/49` is 49.
        let number: u32 = interface.strip_prefix("ethernet-")?.rsplit_once('/')?.1.parse().ok()?;
        number.to_string()
    };
    let platform = platform(text);
    let svg = CHASSIS.iter().find(|(name, _)| name.eq_ignore_ascii_case(platform))?.1;
    (port != "0").then(|| format!("![{platform}](data:image/svg+xml;base64,{})", base64(highlight(svg, &port).as_bytes())))
}

/// The drawing with the element of that id filled in.
// ponytail: the drawings are this repository's own, with attributes in double quotes, so the tag
// is edited as text. Parse the XML if drawings of other makes are ever taken in.
fn highlight(svg: &str, id: &str) -> String {
    let Ok(with_id) = Regex::new(&format!(r#"\sid="{}""#, regex::escape(id))) else { return svg.to_owned() };
    let Some(found) = with_id.find(svg) else { return svg.to_owned() };
    let (Some(start), Some(length)) = (svg[..found.start()].rfind('<'), svg[found.start()..].find('>')) else { return svg.to_owned() };
    let tag = &svg[start..found.start() + length];
    let (tag, closing) = tag.strip_suffix('/').map_or((tag, ">"), |tag| (tag, "/>"));
    let (before, after) = (&svg[..start], &svg[found.start() + length + 1..]);
    format!(r#"{before}{} fill="{HIGHLIGHT}" opacity="0.8"{closing}{after}"#, DRAWN.replace_all(tag, "").trim_end())
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().fold(0u32, |bits, &byte| bits << 8 | byte as u32) << (8 * (3 - chunk.len()));
        for digit in 0..4 {
            let shown = digit <= chunk.len();
            out.push(if shown { DIGITS[(bits >> (18 - 6 * digit) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_platform_is_named_in_a_comment() {
        assert_eq!(platform("# platform=ixr-d3 version=26.10.1\n"), "7220-IXR-D3");
        assert_eq!(platform("// Platform = 7220-ixr-d5\n"), "7220-IXR-D5");
        assert_eq!(platform("platform=ixr-d3\n"), DEFAULT);
        assert_eq!(platform("# platform=nothing\n"), DEFAULT);
        assert!(interfaces("7220-IXR-D3").contains(&"ethernet-1/32".to_owned()));
        assert_eq!(interfaces("nothing"), interfaces(DEFAULT));
        assert!(names().windows(2).all(|pair| pair[0] < pair[1]) && names().contains(&DEFAULT));
    }

    #[test]
    fn only_front_panel_ports_are_of_a_platform() {
        for name in ["ethernet-1/1", "ethernet-1/34", "mgmt0", "system0", "lo0", "irb0", "lag1", "ethernet-1/3/1", "ethernet-1/3/4"] {
            assert!(!lacks("7220-IXR-D3L", name), "{name}");
        }
        for name in ["ethernet-1/35", "ethernet-1/99", "ethernet-2/1", "ethernet-1/35/1"] {
            assert!(lacks("7220-IXR-D3L", name), "{name}");
        }
    }

    #[test]
    fn base64_pads() {
        assert_eq!([base64(b""), base64(b"f"), base64(b"fo"), base64(b"foo"), base64(b"foob")], ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }

    #[test]
    fn the_port_of_an_interface_is_lit() {
        let svg = "<svg><path id=\"4\" d=\"m 1\"\n fill=\"none\" style=\"fill:none\"/><g id=\"14\"></g></svg>";
        assert_eq!(highlight(svg, "4"), "<svg><path id=\"4\" d=\"m 1\" fill=\"#005aff\" opacity=\"0.8\"/><g id=\"14\"></g></svg>");
        assert_eq!(highlight(svg, "14"), "<svg><path id=\"4\" d=\"m 1\"\n fill=\"none\" style=\"fill:none\"/><g id=\"14\" fill=\"#005aff\" opacity=\"0.8\"></g></svg>");
        assert_eq!(highlight(svg, "1"), svg);
        let image = front_panel("ethernet-1/49", "# platform=ixr-d2l\n").unwrap();
        assert!(image.starts_with("![7220-IXR-D2L](data:image/svg+xml;base64,"));
        assert_eq!(front_panel("ethernet-1/0", ""), None);
        assert_eq!(front_panel("lag1", ""), None);
        assert_eq!(front_panel("ethernet-1/1", "# platform=7250-IXR-6e\n"), None);
    }
}
