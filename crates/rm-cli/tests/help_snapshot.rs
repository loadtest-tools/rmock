// SPDX-License-Identifier: Apache-2.0

use std::path::PathBuf;

#[test]
fn help_output_matches_snapshot() {
    let rendered = rm_cli::command().render_long_help().to_string();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("snapshots")
        .join("help.txt");
    if std::env::var_os("UPDATE_RM_HELP_SNAPSHOT").is_some() {
        std::fs::write(&path, &rendered).expect("write snapshot");
    }
    let expected = std::fs::read_to_string(&path).expect("read help snapshot");
    assert_eq!(
        rendered, expected,
        "CLI help changed; inspect the diff and rerun with UPDATE_RM_HELP_SNAPSHOT=1 if intentional"
    );
}
