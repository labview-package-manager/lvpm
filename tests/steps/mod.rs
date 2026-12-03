//! The cucumber steps of the characterization features, grouped by what they
//! do: set a scenario up, work with a venv, run a command, check a recording,
//! call core in-process.

pub mod add_remove;
pub mod build;
pub mod cache;
pub mod cancel;
pub mod check;
pub mod community;
pub mod core_io;
pub mod destination;
pub mod direct_uninstall;
pub mod docs;
pub mod file_type;
pub mod github;
pub mod global_install;
pub mod global_labview;
pub mod headless;
pub mod hooks;
pub mod in_process;
pub mod init;
pub mod install;
pub mod installation;
pub mod json;
pub mod lock;
pub mod manifest;
pub mod oci_ghcr;
pub mod oci_install;
pub mod oci_logins;
pub mod oci_referrers;
pub mod output;
pub mod output_regressions;
pub mod pilots;
pub mod public_indexes;
pub mod publish;
pub mod query;
pub mod recording;
pub mod run;
pub mod setup;
pub mod solver;
pub mod sources;
pub mod staleness;
pub mod sync;
pub mod sync_asks;
pub mod upgrade;
pub mod venv;
pub mod venv_overlay;
