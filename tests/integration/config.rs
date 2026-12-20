//! Configuration problems as the user sees them: rows in the results.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::common::{Sandbox, names};

fn first_row(sb: &Sandbox) -> (String, String) {
    let (lines, _) = sb.session("{\"Search\":\"pass \"}\n\"Exit\"\n");
    let row = &lines[0]["Append"];
    (
        row["name"].as_str().unwrap().to_owned(),
        row["description"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn relative_store_dir_is_rejected_and_defaults_apply() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]).config("store_dir = \"pass\"\n");
    let (lines, _) = sb.session("{\"Search\":\"pass \"}\n\"Exit\"\n");
    // Falls back to PASSWORD_STORE_DIR, which has the entry.
    assert_eq!(names(&lines), ["Config error, using defaults", "bank"]);
    assert!(
        lines[0]["Append"]["description"]
            .as_str()
            .unwrap()
            .contains("`store_dir` must be an absolute path")
    );
}

#[test]
fn missing_store_is_explained() {
    let sb = Sandbox::new();
    sb.config(&format!("store_dir = {:?}\n", sb.path("nowhere")));
    let (name, description) = first_row(&sb);
    assert_eq!(name, "Password store not found");
    assert!(
        description.contains("nowhere does not exist"),
        "{description}"
    );
}

#[test]
fn unwritable_log_directory_is_explained() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]).config("log = true\n");
    let state = sb.path("state");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o500)).unwrap();
    let writable_anyway = fs::write(state.join("probe"), b"").is_ok(); // root
    let (name, description) = first_row(&sb);
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    if !writable_anyway {
        assert_eq!(name, "Log file unavailable");
        assert!(description.contains("Permission denied"), "{description}");
    }
}
