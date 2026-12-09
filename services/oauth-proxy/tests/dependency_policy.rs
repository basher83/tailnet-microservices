//! Workspace dependency policy, enforced by `cargo test`.
//!
//! Crates listed in `BANNED` must not appear anywhere in the resolved
//! `Cargo.lock`, either as a direct dependency of a workspace member or
//! transitively. Removing an entry requires a maintainer-approved issue
//! (see AGENTS.md, "Banned dependencies").

use std::path::Path;

/// `(crate name, reason and replacement)`.
const BANNED: &[(&str, &str)] = &[(
    "uuid",
    "request IDs are `format!(\"req_{:032x}\", rand::random::<u128>())`; \
     `rand` is already compiled for anthropic-auth, while uuid v4 adds a crate \
     and a getrandom syscall per request",
)];

fn locked_package_names(lockfile: &str) -> Vec<&str> {
    lockfile
        .lines()
        .filter_map(|line| line.strip_prefix("name = \""))
        .filter_map(|rest| rest.strip_suffix('"'))
        .collect()
}

#[test]
fn banned_crates_are_absent_from_cargo_lock() {
    let lock_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    let lockfile = std::fs::read_to_string(&lock_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", lock_path.display()));
    let names = locked_package_names(&lockfile);
    assert!(
        names.contains(&"oauth-proxy"),
        "{} does not look like the workspace lockfile",
        lock_path.display()
    );

    let violations: Vec<String> = BANNED
        .iter()
        .filter(|(banned, _)| names.contains(banned))
        .map(|(banned, reason)| format!("`{banned}` is banned: {reason}"))
        .collect();
    assert!(
        violations.is_empty(),
        "banned crates found in Cargo.lock (run `cargo tree -i <crate>` to find who pulls them in):\n{}",
        violations.join("\n")
    );
}
