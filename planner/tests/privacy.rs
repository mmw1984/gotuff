use std::collections::{HashMap, HashSet};
use std::process::Command;

use serde_json::Value;

fn forbidden(name: &str) -> bool {
    [
        "reqwest",
        "hyper",
        "ureq",
        "surf",
        "isahc",
        "tokio",
        "mio",
        "socket2",
        "async-net",
        "async-io",
        "async-std",
        "smol",
        "curl",
        "quinn",
        "h2",
    ]
    .iter()
    .any(|prefix| name == *prefix || name.starts_with(&format!("{prefix}-")))
}

fn network_dependencies(metadata: &Value, root: &str) -> Vec<String> {
    let names: HashMap<_, _> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|package| {
            (
                package["id"].as_str().unwrap(),
                package["name"].as_str().unwrap(),
            )
        })
        .collect();
    let nodes: HashMap<_, _> = metadata["resolve"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| (node["id"].as_str().unwrap(), node))
        .collect();
    let mut pending = vec![root];
    let mut visited = HashSet::new();
    let mut found = Vec::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let name = names[id];
        if forbidden(name) {
            found.push(name.to_owned());
        }
        for dependency in nodes[id]["dependencies"].as_array().unwrap() {
            pending.push(dependency.as_str().unwrap());
        }
    }
    found.sort();
    found
}

#[test]
fn planner_dependency_graph_has_no_network_crates() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata must run to enforce planner privacy");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let planner = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == env!("CARGO_PKG_NAME"))
        .unwrap();
    let found = network_dependencies(&metadata, planner["id"].as_str().unwrap());
    assert!(
        found.is_empty(),
        "planner has network dependencies: {found:?}"
    );
}

#[test]
fn guard_walks_transitive_dependencies_but_not_unrelated_packages() {
    let mut metadata = serde_json::json!({
        "packages": [
            {"id": "planner", "name": "hk-planner"},
            {"id": "helper", "name": "helper"},
            {"id": "http", "name": "hyper-util"}
        ],
        "resolve": {"nodes": [
            {"id": "planner", "dependencies": []},
            {"id": "helper", "dependencies": ["http", "planner"]},
            {"id": "http", "dependencies": []}
        ]}
    });
    assert!(network_dependencies(&metadata, "planner").is_empty());
    metadata["resolve"]["nodes"][0]["dependencies"] = serde_json::json!(["helper"]);
    assert_eq!(network_dependencies(&metadata, "planner"), ["hyper-util"]);
    for name in ["reqwest", "hyper", "ureq", "surf", "isahc", "tokio-net"] {
        assert!(forbidden(name), "guard must reject {name}");
    }
}
