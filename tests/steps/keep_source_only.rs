//! Steps of the source-only scenarios (#143): a tree holding a typedef as
//! LabVIEW saved it, and what linkfix leaves of it.

use crate::CliWorld;
use cucumber::{given, then};
use lvpm_core::linkfix::Rsrc;
use std::path::Path;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/source-only");

/// `LVSR` `viFlags2` bit: "separate compiled code".
const SOURCE_ONLY: u32 = 0x400;

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(FIXTURES).join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The fixture with a `VICD` block, as LabVIEW 2012 to 2020 save a
/// source-only typedef; a Save for Previous copy lacks it. Its content is
/// never read: linkfix decides on the block's presence.
fn with_vicd(name: &str) -> Vec<u8> {
    let mut rsrc = Rsrc::parse(&fixture(name)).expect("a LabVIEW file");
    (rsrc.edit_blocks(&[], Some((*b"VICD", b"compiled code".to_vec())))).expect("add VICD");
    rsrc.write()
}

fn put(world: &CliWorld, rel: &str, bytes: &[u8]) {
    let path = world.sandbox.work_dir().join(rel);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("create the tree");
    std::fs::write(&path, bytes).expect("write the typedef");
}

fn read(world: &CliWorld, rel: &str) -> Vec<u8> {
    let path = world.sandbox.work_dir().join(rel);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().expect("a file name")
}

#[given(regex = r#"^a tree holding the typedef fixture "([^"]+)" in "([^"]+)"$"#)]
async fn tree_with_typedef(world: &mut CliWorld, name: String, folder: String) {
    put(world, &format!("{folder}/{name}"), &fixture(&name));
}

#[given(
    regex = r#"^a tree holding the typedef fixture "([^"]+)" with a VICD block in "([^"]+)", as LabVIEW 2012 to 2020 save it$"#
)]
async fn tree_with_typedef_and_vicd(world: &mut CliWorld, name: String, folder: String) {
    put(world, &format!("{folder}/{name}"), &with_vicd(&name));
}

#[then(regex = r#"^"([^"]+)" is byte-identical to its fixture$"#)]
async fn same_as_fixture(world: &mut CliWorld, rel: String) {
    assert!(
        read(world, &rel) == fixture(file_name(&rel)),
        "linkfix changed {rel}"
    );
}

#[then(regex = r#"^"([^"]+)" is byte-identical to what the tree held$"#)]
async fn same_as_held(world: &mut CliWorld, rel: String) {
    assert!(
        read(world, &rel) == with_vicd(file_name(&rel)),
        "linkfix changed {rel}"
    );
}

/// The block idents of one LabVIEW file, sorted.
fn idents(bytes: &[u8]) -> Vec<String> {
    let rsrc = Rsrc::parse(bytes).expect("a LabVIEW file");
    let mut idents: Vec<String> = (rsrc.sections.iter())
        .map(|s| String::from_utf8_lossy(&s.ident).into_owned())
        .collect();
    idents.sort();
    idents
}

fn flags(bytes: &[u8]) -> u32 {
    let rsrc = Rsrc::parse(bytes).expect("a LabVIEW file");
    let lvsr = &(rsrc.sections.iter().find(|s| &s.ident == b"LVSR"))
        .expect("an LVSR block")
        .data;
    u32::from_be_bytes(lvsr[8..12].try_into().expect("LVSR flags"))
}

/// Compared with the same typedef LabVIEW 2026 saved source-only: every
/// compiled block linkfix should have removed shows up as a difference.
#[then(regex = r#"^"([^"]+)" has the flag and the blocks of "([^"]+)"$"#)]
async fn separated_like(world: &mut CliWorld, rel: String, saved: String) {
    let now = read(world, &rel);
    assert_ne!(
        flags(&now) & SOURCE_ONLY,
        0,
        "{rel} is not flagged source-only"
    );
    assert_eq!(idents(&now), idents(&fixture(&saved)), "{rel}'s blocks");
}
