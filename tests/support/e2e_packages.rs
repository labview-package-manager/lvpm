//! The e2e suite's packages, written as raw `.vip` files into a sandbox's
//! local package folder, so a spec can say what the fixture model cannot (a
//! backslashed Target Dir, install hooks), and the VIs they ship.
//!
//! The specs repeat e2e/src/fixtures.rs on purpose: `lvpm-e2e` is a binary
//! crate (upstream's), so these tests cannot import it. The test below fails
//! when a spec line of steps/global_install.rs is no longer in e2e's copy.

use super::sandbox::{LOCAL_PACKAGES_DIR, Sandbox};
use std::io::Write;

/// The e2e suite's VIs (e2e/src/fixtures.rs ships the same files): the
/// caller calls `E2E Call VI.vi` from `<vilib>/lvpm_linux_test`.
pub const CALLER_VI: &[u8] = include_bytes!("../../tools/Test - Relink Packages E2E.vi");
pub const CALL_VI: &[u8] = include_bytes!("../../tools/E2E Call VI.vi");
pub const RELINK_PACKAGES_VI: &[u8] = include_bytes!("../../tools/Relink Packages.vi");
/// Write `<name>-1.0.vip` into the local package folder: one file group,
/// `files`, placed under `target_dir`.
pub fn write_vip(
    sandbox: &Sandbox,
    name: &str,
    requires: &str,
    target_dir: &str,
    files: &[(&str, &[u8])],
) {
    let list: String = (files.iter().enumerate())
        .map(|(i, (file, _))| format!("File {i}=\"{file}\"\n"))
        .collect();
    let spec = format!(
        "[Dependencies]\nRequires=\"{requires}\"\n\
         [File Group 0]\nTarget Dir=\"{target_dir}\"\nNum Files={}\n{list}",
        files.len()
    );
    let members: Vec<(String, &[u8])> = (files.iter())
        .map(|(file, bytes)| (format!("File Group 0/{file}"), *bytes))
        .collect();
    let members: Vec<(&str, &[u8])> = (members.iter())
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    write_vip_spec(sandbox, name, &spec, &members);
}

/// Write `<name>-1.0.vip` into the local package folder: `spec` after its
/// `[Package]` section, and `members` at their paths in the archive.
pub fn write_vip_spec(sandbox: &Sandbox, name: &str, spec: &str, members: &[(&str, &[u8])]) {
    let path = sandbox
        .root()
        .join(LOCAL_PACKAGES_DIR)
        .join(format!("{name}-1.0.vip"));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).expect("create the package"));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("spec", options).expect("start the spec");
    write!(zip, "[Package]\nName=\"{name}\"\nVersion=\"1.0\"\n{spec}").expect("write the spec");
    for (member, bytes) in members {
        zip.start_file(*member, options).expect("start a member");
        zip.write_all(bytes).expect("write a member");
    }
    zip.finish().expect("finish the package");
}

/// The caller in a folder of its own: LabVIEW searches a missing subVI below
/// the top-level VI's folder, and must not find one there.
pub fn write_caller(sandbox: &Sandbox) {
    let dir = sandbox.work_dir().join("caller");
    std::fs::create_dir_all(&dir).expect("create the caller folder");
    std::fs::write(dir.join("caller.vi"), CALLER_VI).expect("write the caller");
}

#[cfg(test)]
mod tests {
    /// The spec lines of the global install scenario's packages, which repeat
    /// e2e's `write_packages`.
    #[test]
    fn the_global_specs_are_still_the_ones_e2e_writes() {
        let e2e = include_str!("../../e2e/src/fixtures.rs");
        let ours = include_str!("../steps/global_install.rs");
        let spec_lines: Vec<&str> = (ours.lines())
            .filter(|l| {
                ["Target Dir=", "PreInstall=", "PostInstall=", "File "]
                    .iter()
                    .any(|k| l.starts_with(k))
            })
            .collect();
        assert!(spec_lines.len() >= 8, "found only {spec_lines:?}");
        let gone: Vec<&&str> = (spec_lines.iter())
            .filter(|l| !e2e.lines().any(|e| e.trim() == l.trim()))
            .collect();
        assert!(gone.is_empty(), "not in e2e/src/fixtures.rs: {gone:?}");
    }
}
