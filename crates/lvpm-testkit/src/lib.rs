//! Test-only helpers shared by the root test suites and lvpm-tui's: the
//! fixture packages, the local feed that serves them, the fake of GitHub's
//! releases API and of a GitLab instance, a fake OCI registry, Docker credential helper and `gh`, and the
//! event sink that records what core emits. Nothing here ships.

// Test code reads the test process's environment; `clippy.toml` bars that
// from `lvpm-core` only.
#![allow(clippy::disallowed_methods)]

pub mod events;
pub mod feed;
pub mod fixtures;
pub mod gh;
pub mod github;
pub mod gitlab;
pub mod glab;
pub mod helper;
mod http;
pub mod oci;
