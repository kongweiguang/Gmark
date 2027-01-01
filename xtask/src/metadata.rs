// @author kongweiguang

//! Cargo metadata loading backed by `serde_json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

#[derive(Clone, Debug)]
pub(crate) struct Package {
    pub(crate) dependencies: BTreeSet<String>,
    pub(crate) normal_dependencies: BTreeSet<String>,
    pub(crate) manifest_path: PathBuf,
    pub(crate) name: String,
}

#[derive(Debug)]
pub(crate) struct WorkspaceMetadata {
    packages: BTreeMap<String, Package>,
}

impl WorkspaceMetadata {
    pub(crate) fn package(&self, name: &str) -> Option<&Package> {
        self.packages.get(name)
    }

    pub(crate) fn is_workspace_package(&self, name: &str) -> bool {
        self.packages.contains_key(name)
    }
}

#[derive(Deserialize)]
struct RawMetadata {
    packages: Vec<RawPackage>,
}

#[derive(Deserialize)]
struct RawPackage {
    name: String,
    manifest_path: String,
    dependencies: Vec<RawDependency>,
}

#[derive(Deserialize)]
struct RawDependency {
    name: String,
    #[serde(default)]
    kind: Option<String>,
}

/// Load the `cargo metadata --no-deps --format-version=1` inventory view of the current workspace.
///
/// Reuse `serde_json` to replace the handwritten JSON parser, thereby avoiding errors due to escaping/field evolution boundaries and reducing maintenance costs.
pub(crate) fn load(root: &Path) -> Result<WorkspaceMetadata, String> {
    let manifest_path = root.join("Cargo.toml");
    if !manifest_path.is_file() {
        return Err(format!(
            "architecture gate requires '{}'; Cargo metadata cannot be loaded",
            manifest_path.display()
        ));
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(root)
        .arg("metadata")
        .arg("--no-deps")
        .arg("--format-version=1")
        .arg("--manifest-path")
        .arg(&manifest_path)
        .output()
        .map_err(|error| format!("failed to execute Cargo metadata: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "Cargo metadata failed for '{}': {}",
            manifest_path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_metadata(&String::from_utf8_lossy(&output.stdout))
}

fn parse_metadata(input: &str) -> Result<WorkspaceMetadata, String> {
    let raw: RawMetadata = serde_json::from_str(input)
        .map_err(|error| format!("failed to parse Cargo metadata JSON: {error}"))?;
    let mut packages = BTreeMap::new();
    for package in raw.packages {
        let mut dependencies = BTreeSet::new();
        let mut normal_dependencies = BTreeSet::new();
        for dependency in package.dependencies {
            if dependency.kind.as_deref() != Some("dev") {
                normal_dependencies.insert(dependency.name.clone());
            }
            dependencies.insert(dependency.name);
        }
        packages.insert(
            package.name.clone(),
            Package {
                dependencies,
                normal_dependencies,
                manifest_path: PathBuf::from(package.manifest_path),
                name: package.name,
            },
        );
    }
    Ok(WorkspaceMetadata { packages })
}
