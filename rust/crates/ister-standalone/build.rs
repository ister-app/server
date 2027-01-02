//! Lists the Flyway migrations of the Java side, so they are compiled into the server.

use std::fmt::Write;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let directory = manifest.join("../../../database/src/main/resources/db/migration");
    println!("cargo:rerun-if-changed={}", directory.display());

    let mut found: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&directory).expect("the directory of the Flyway migrations") {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix('V') else { continue };
        let Some((version, description)) = rest.split_once("__") else { continue };
        if !description.ends_with(".sql") {
            continue;
        }
        let version: u32 = version.parse().unwrap_or_else(|_| panic!("{name}: the version is not a number"));
        found.push((version, name, path.canonicalize().unwrap()));
    }
    found.sort();

    let mut code = String::from("pub const MIGRATIONS: &[Migration] = &[\n");
    for (version, name, path) in found {
        writeln!(
            code,
            "    Migration {{ version: {version}, script: {name:?}, sql: include_str!({:?}) }},",
            path.display().to_string()
        )
        .unwrap();
    }
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("migrations.rs");
    std::fs::write(out, code).unwrap();
}
