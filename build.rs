//! Lists the SR Linux platform files for `src/srlinux.rs` to embed: every file in the two
//! directories, so a new platform is a new file and nothing else.

use std::path::Path;
use std::{env, fs};

fn main() {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    let mut code = String::new();
    for (name, dir, extension) in [("INTERFACES", "srlinux/interfaces", "json"), ("CHASSIS", "srlinux/chassis", "svg")] {
        println!("cargo:rerun-if-changed={dir}");
        let entries = fs::read_dir(Path::new(&root).join(dir)).unwrap();
        let mut files: Vec<_> = entries.map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == extension)).collect();
        files.sort();
        code += &format!("static {name}: &[(&str, &str)] = &[\n");
        for file in files {
            code += &format!("    ({:?}, include_str!({:?})),\n", file.file_stem().unwrap().to_str().unwrap(), file.to_str().unwrap());
        }
        code += "];\n";
    }
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("assets.rs"), code).unwrap();
}
