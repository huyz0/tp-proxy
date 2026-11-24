//! A typed view of `cargo metadata`, just enough for the graph checks.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::proc::capture;

/// The kind of a dependency edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Linked into the crate.
    Normal,
    /// Used by a build script.
    Build,
    /// Tests and benches only.
    Dev,
}

impl Kind {
    fn parse(v: &Value) -> Self {
        match v.as_str() {
            Some("dev") => Kind::Dev,
            Some("build") => Kind::Build,
            _ => Kind::Normal,
        }
    }
}

/// A workspace package and its declared dependencies.
#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub deps: Vec<(String, Kind)>,
}

/// Declared dependencies of the packages a manifest names, without resolving
/// anything (offline, no registry access).
pub fn packages(manifest: &Path) -> Result<Vec<Package>, String> {
    let json = metadata(manifest, true)?;
    let pkgs = json["packages"].as_array().cloned().unwrap_or_default();
    Ok(pkgs
        .iter()
        .map(|p| Package {
            name: str_of(&p["name"]),
            deps: p["dependencies"]
                .as_array()
                .map(|ds| {
                    ds.iter()
                        .map(|d| (str_of(&d["name"]), Kind::parse(&d["kind"])))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect())
}

/// The resolved graph: package name to the names it links (normal edges only).
pub fn linked_graph(manifest: &Path) -> Result<BTreeMap<String, Vec<String>>, String> {
    let json = metadata(manifest, false)?;
    let mut names = BTreeMap::new();
    for p in json["packages"].as_array().into_iter().flatten() {
        names.insert(str_of(&p["id"]), str_of(&p["name"]));
    }
    let mut graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in json["resolve"]["nodes"].as_array().into_iter().flatten() {
        let Some(from) = names.get(&str_of(&node["id"])) else {
            continue;
        };
        let linked = node["deps"].as_array().into_iter().flatten().filter(|d| {
            d["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|k| Kind::parse(&k["kind"]) == Kind::Normal)
        });
        let entry = graph.entry(from.clone()).or_default();
        for dep in linked {
            if let Some(name) = names.get(&str_of(&dep["pkg"])) {
                entry.push(name.clone());
            }
        }
    }
    Ok(graph)
}

fn metadata(manifest: &Path, no_deps: bool) -> Result<Value, String> {
    let manifest = manifest.to_string_lossy();
    let mut args = vec![
        "metadata",
        "--format-version",
        "1",
        "--manifest-path",
        &manifest,
    ];
    if no_deps {
        args.push("--no-deps");
    }
    let dir = Path::new(&*manifest).parent().unwrap_or(Path::new("."));
    let out = capture(dir, "cargo", &args)?;
    serde_json::from_str(&out).map_err(|e| format!("cargo metadata: bad JSON: {e}"))
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}
