//! Questions about what lvpm knows, answered as data: the front end decides
//! how many rows to show and what to call them.

use super::env::{Destination, OpEnv};
use super::session::Downloads;
use crate::cache::Cache;
use crate::config;
use crate::errors::ListingFailures;
use crate::events::Event;
use crate::fetch;
use crate::git_host::GitHostKind;
use crate::index::{self, Entry, Import};
use crate::install::{self, Manifest};
use crate::paths;
use crate::project::{self, PackageArg, same_name};
use crate::spec::Spec;
use crate::target::LvTarget;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::Path;

/// The LabVIEW installations detected on this machine, newest first, narrowed
/// to `--labview-bitness` when it is given.
pub fn targets(env: &OpEnv) -> Result<Vec<LvTarget>> {
    env.pickable()
}

/// The LabVIEW year `entry` needs when `target` is older than that, so that
/// install would refuse it there; `None` when it fits. The installed release
/// counts, not only its year: 26.0 does not run what needs 26.3.
pub fn needs_newer_labview(entry: &Entry, target: &LvTarget) -> Option<u32> {
    let needs = entry.lv_min?;
    (!entry.fits_labview(target.version)).then(|| 2000 + needs.trunc() as u32)
}

/// The version of one package that install would resolve with no floor:
/// the newest of `versions` (newest first) that `target` can take.
pub fn resolvable<'e>(versions: &'e [Entry], target: Option<&LvTarget>) -> Option<&'e Entry> {
    versions
        .iter()
        .find(|e| target.is_none_or(|t| e.fits_labview(t.version)))
}

/// Every package whose name or display name contains `query`, newest version
/// of each, by name. All of them: a front end that shows fewer says so itself.
pub fn search(env: &OpEnv, query: &str) -> Result<Vec<Entry>> {
    let manifest = env.manifest_for(None, None)?;
    // A search asks the community indexes for nothing: they have no catalogue.
    let index = env.load_index(manifest.as_ref(), &[])?;
    Ok(index.search(query).into_iter().cloned().collect())
}

/// Every version of every package the sources list, by name and then newest
/// first, narrowed to names or display names containing `query` in any case.
/// A source that cannot be read is named in `failed` and the others are still
/// listed; when every source fails and nothing is imported, so does this.
pub fn catalog(env: &OpEnv, query: Option<&str>) -> Result<Catalog> {
    catalog_asking(env, query, None)
}

/// [`catalog`], with the community indexes also asked for the manifest's
/// dependencies and what those require, as `lvpm cache refresh` reads them.
pub fn catalog_of_project(env: &OpEnv) -> Result<Catalog> {
    catalog_asking(env, None, Some(&[]))
}

/// [`catalog`], with the community indexes asked for the manifest's
/// dependencies and `own`, and what those require; `None` asks for nothing, as
/// [`catalog`] does, the indexes having no catalogue.
fn catalog_asking(env: &OpEnv, query: Option<&str>, own: Option<&[String]>) -> Result<Catalog> {
    let manifest = env.manifest_for(None, None)?;
    let wanted = own.map_or_else(Vec::new, |own| {
        super::env::wanted_names(manifest.as_ref().map(|(_, project)| project), own)
    });
    let mut failed = Vec::new();
    let loaded = env.load_index_each(manifest.as_ref(), &wanted, |source, error| {
        match error.downcast_ref::<ListingFailures>() {
            // Every OCI feed fails in one error; each is a source of its own.
            Some(listing) => {
                let mut feeds: Vec<String> = Vec::new();
                for f in listing.failures() {
                    if !feeds.contains(&f.feed.to_string()) {
                        feeds.push(f.feed.to_string());
                    }
                }
                for feed in feeds {
                    let lines = listing
                        .failures()
                        .iter()
                        .filter(|f| f.feed.to_string() == feed);
                    let why: Vec<String> = lines.map(ToString::to_string).collect();
                    failed.push((
                        feed,
                        why.join(
                            "
",
                        ),
                    ));
                }
            }
            None => failed.push((source.to_string(), format!("{error:#}"))),
        }
        Ok(())
    })?;
    let all_failed = !failed.is_empty() && failed.len() == loaded.sources.len();
    if all_failed && loaded.index.entries.is_empty() {
        let why: Vec<String> = failed.iter().map(|(s, e)| format!("{s}: {e}")).collect();
        anyhow::bail!("no package source could be read:\n  {}", why.join("\n  "));
    }
    let mut entries: Vec<Entry> = loaded
        .index
        .matching(query.unwrap_or(""))
        .cloned()
        .collect();
    // Names equal under `name_key` (ASCII case) are one package, so they sort together.
    entries.sort_by_cached_key(|e| {
        (
            crate::project::name_key(&e.name),
            std::cmp::Reverse(e.version.clone()),
        )
    });
    Ok(Catalog {
        entries,
        sources: loaded.sources,
        failed,
    })
}

/// The answer to [`catalog`].
#[derive(Debug, Serialize)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    /// Every source asked: each local folder, then each feed's index URL.
    pub sources: Vec<String>,
    /// The sources that could not be read, with why.
    pub failed: Vec<(String, String)>,
}

/// The details of one version of a package: `name` gives the newest version,
/// `name@constraint` the newest the constraint admits, read as `install` reads
/// it (`1.0`, `>=1.0`, `*`), and an error when none does. Its archive is read
/// from the cache, or downloaded into it, so no destination and no LabVIEW is
/// needed.
pub fn info(env: &OpEnv, package: &str) -> Result<PackageInfo> {
    let arg = PackageArg::parse(package)?;
    let constraint = arg.read_constraint()?;
    let catalog = catalog_asking(env, Some(&arg.name), Some(std::slice::from_ref(&arg.name)))?;
    let versions: Vec<Entry> = catalog
        .entries
        .into_iter()
        .filter(|e| same_name(&e.name, &arg.name))
        .collect();
    // A source that could not be read may hold what was asked for.
    let unread: String = catalog
        .failed
        .iter()
        .map(|(source, why)| format!("\ncould not read {source}: {why}"))
        .collect();
    if versions.is_empty() {
        bail!(
            "no package named {:?} in:\n  {}{unread}",
            arg.name,
            catalog.sources.join("\n  ")
        );
    }
    // Newest first, so the first admitted is the newest.
    let entry = versions
        .iter()
        .find(|e| constraint.admits(&e.version))
        .with_context(|| {
            let known: Vec<String> = versions.iter().map(|e| e.version.to_string()).collect();
            let wanted = arg.constraint.as_deref().unwrap_or_default();
            format!(
                "{} has no version {wanted}; it has {}{unread}",
                arg.name,
                known.join(", ")
            )
        })?
        .clone();
    let what = format!("{} {}", entry.name, entry.version);
    let bytes = archive_bytes(env, &entry)
        .with_context(|| format!("could not fetch {what} from {}", entry.source))?;
    let spec = install::open_archive(bytes)
        .and_then(|mut zip| install::read_spec(&mut zip))
        .with_context(|| format!("the archive of {what} could not be read"))?;
    Ok(PackageInfo {
        entry,
        versions,
        spec,
        failed: catalog.failed,
    })
}

/// The archive of `entry`, downloaded into the cache unless it is on hand;
/// a download says so first.
fn archive_bytes(env: &OpEnv, entry: &Entry) -> Result<Vec<u8>> {
    // Before the cache or a local file is read: an index's url is its own to
    // write. A GitLab publisher's url is checked through the API by the
    // download, and only when the file is not cached (see `Downloads`).
    let gitlab = (entry.index_pin.as_ref()).is_some_and(|pin| pin.host == GitHostKind::GitLab);
    if !gitlab {
        fetch::check_index_url(entry, &env.github.web_base())?;
    }
    // No HTTP client is built when the cache already has it.
    if let Some(bytes) = fetch::on_hand(&Cache::open(&env.config.cache)?, entry)? {
        return Ok(bytes);
    }
    env.sink.emit(Event::ArchiveFetching {
        name: entry.name.clone(),
        version: entry.version.to_string(),
    });
    Downloads::open(env)?.fetch(entry)
}

/// The answer to [`info`].
#[derive(Debug, Serialize)]
pub struct PackageInfo {
    /// The version shown: its requirements, minimum LabVIEW and source.
    pub entry: Entry,
    /// Every version the sources list, newest first, each with its source.
    pub versions: Vec<Entry>,
    /// The shown version's spec: its description fields and file groups.
    pub spec: Spec,
    /// The sources that could not be read, with why, as in [`Catalog`].
    pub failed: Vec<(String, String)>,
}

/// What lvpm has installed into the selected destination.
/// Also says whether they are a venv's, whose list shows fewer hooks.
pub fn list(env: &OpEnv) -> Result<(Vec<Manifest>, bool)> {
    let destination = env.read_destination()?;
    let in_venv = matches!(destination, Destination::Venv(_));
    let installed = install::list_installed_noting(&destination.store(), &mut |path, error| {
        env.sink.emit(Event::InstallRecordIgnored {
            path: path.to_path_buf(),
            error,
        })
    })?;
    Ok((installed, in_venv))
}

/// The effective value of a setting, one string per value.
pub fn config_get(env: &OpEnv, key: &str) -> Result<Vec<String>> {
    config::get(&env.config, key)
}

/// Change a user-level setting. Writes the user's config file; `env.config`
/// is what the command started with and is not updated. A relative path is
/// taken from the directory the command was run from.
pub fn config_set(env: &OpEnv, key: &str, values: &[String]) -> Result<()> {
    config::set(key, values, &env.cwd)
}

/// Import a package archive, or the packages directly inside a directory, into
/// the shared cache. A relative `path` is taken from the directory the command
/// was run from.
pub fn cache_add(env: &OpEnv, path: &Path) -> Result<Vec<Import>> {
    index::cache_add(
        &env.config.cache,
        &paths::resolve(&env.cwd, path),
        env.refresh,
    )
}

/// The `[sources]` line a clone would need for what `cache add` imported from
/// `path`, when `path` is a folder (or a file in one) inside the current project
/// and `lvpm.toml` has no path source for it yet: `name = { path = "folder" }`.
/// `lvpm.toml` is never edited (ADR 11, point 12).
pub fn cache_add_source_hint(env: &OpEnv, path: &Path) -> Option<String> {
    let manifest = project::find_manifest(&paths::clean(&env.cwd))?;
    let root = manifest.parent()?;
    let given = paths::resolve(&env.cwd, path);
    let folder = if given.is_dir() {
        given
    } else {
        given.parent()?.to_path_buf()
    };
    // The real path: it resolves `..`, takes the on-disk case, and a link or
    // junction out of the project (refused as a path source) lands outside.
    let (real_root, real_folder) = (root.canonicalize().ok()?, folder.canonicalize().ok()?);
    let steps: Option<Vec<&str>> = real_folder
        .strip_prefix(&real_root)
        .ok()?
        .components()
        .map(|step| match step {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    let folder = steps?.join("/");
    if folder.is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(&manifest).ok()?;
    let (edited, key) = crate::manifest_edit::set_path_source(&text, &folder).ok()?;
    // toml_edit quotes a key or value that needs it (a space, a dot).
    (edited != text).then(|| {
        let key = toml_edit::Key::new(key).to_string();
        let folder = toml_edit::Value::from(folder).to_string();
        let folder = folder.trim();
        format!("{key} = {{ path = {folder} }}")
    })
}

/// What the cache holds: the entries of `name`, or of every package.
pub fn cache_list(env: &OpEnv, name: Option<&str>) -> Result<crate::cache::Contents> {
    Cache::open(&env.config.cache)?.contents(name)
}

/// What `cache remove` would take out of the cache.
#[derive(Debug)]
pub struct CacheRemoval {
    pub entries: Vec<crate::cache::CacheEntry>,
    /// Removed imports the current project's `lvpm.lock` lists at the same
    /// version and SHA-256, with no downloaded entry left holding it once the
    /// removal is done: name and version.
    pub needed_by_lock: Vec<(String, String)>,
}

/// The entries `targets` (`name` or `name@version`) name. A target that
/// matches nothing is an error naming it; nothing is removed here.
pub fn cache_remove_plan(env: &OpEnv, targets: &[String]) -> Result<CacheRemoval> {
    let cache = Cache::open(&env.config.cache)?;
    let mut entries: Vec<crate::cache::CacheEntry> = Vec::new();
    for target in targets {
        let (name, version) = match target.split_once('@') {
            Some((name, version)) => (name, Some(version)),
            None => (target.as_str(), None),
        };
        if name.is_empty() || version.is_some_and(str::is_empty) {
            bail!("{target:?} is not a package: write name or name@version");
        }
        let found = cache.find(name, version)?;
        if found.is_empty() {
            match version {
                Some(version) => bail!("the cache holds no {name} {version}"),
                None => bail!("the cache holds no package {name}"),
            }
        }
        for entry in found {
            if !entries.iter().any(|e| e.key() == entry.key()) {
                entries.push(entry);
            }
        }
    }
    // The same manifest `lock` and `sync` use: `--project` and a venv's count.
    let lock_path = env
        .manifest_for(None, None)?
        .map(|(manifest, _)| manifest.with_file_name(crate::lockfile::FILE_NAME));
    let lockfile = match lock_path {
        Some(path) => match crate::lockfile::Lockfile::read(&path) {
            Ok(lock) => Some(lock),
            Err(why)
                if why
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
            {
                None
            }
            Err(why) => bail!(
                "{} cannot be read, so a removal cannot be checked against it: {why:#}",
                path.display()
            ),
        },
        None => None,
    };
    let cached = cache.contents(None)?.entries;
    let mut needed_by_lock = Vec::new();
    for entry in &entries {
        // A downloaded copy of this version that stays once the command is
        // done: one this command removes backs nothing afterwards.
        let download_left = || {
            cached.iter().any(|e| {
                e.kind == crate::cache::EntryKind::Downloaded
                    && e.sha256 == entry.sha256
                    && same_name(&e.name, &entry.name)
                    && e.version == entry.version
                    && !entries.iter().any(|r| r.key() == e.key())
            })
        };
        let in_lock = lockfile.as_ref().is_some_and(|lock| {
            lock.packages.iter().any(|p| {
                same_name(&p.name, &entry.name)
                    && crate::version::Version::parse(&p.version)
                        == crate::version::Version::parse(&entry.version)
                    && p.sha256 == entry.sha256
            })
        });
        let pair = (entry.name.clone(), entry.version.clone());
        if entry.kind == crate::cache::EntryKind::Imported
            && in_lock
            && !download_left()
            && !needed_by_lock.contains(&pair)
        {
            needed_by_lock.push(pair);
        }
    }
    Ok(CacheRemoval {
        entries,
        needed_by_lock,
    })
}

/// Remove the archives no entry refers to; what was deleted comes back.
pub fn cache_prune(env: &OpEnv) -> Result<crate::cache::Archives> {
    Cache::open(&env.config.cache)?.prune()
}

/// Remove `entries`; the archives deleted come back.
pub fn cache_remove(
    env: &OpEnv,
    entries: &[crate::cache::CacheEntry],
) -> Result<crate::cache::Archives> {
    Cache::open(&env.config.cache)?.remove_entries(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::events::NullSink;
    use std::path::PathBuf;

    fn env_with(cache: &str, venv_dir: &str, targets: Vec<LvTarget>) -> OpEnv<'static> {
        let config = Config {
            log_dir: Default::default(),
            venv_title: Default::default(),
            cache: PathBuf::from(cache),
            hooks_run: Vec::new(),
            local_sources: vec![PathBuf::from("packages-a"), PathBuf::from("packages-b")],
            venv_dir: PathBuf::from(venv_dir),
            ..Default::default()
        };
        OpEnv::new(&NullSink, config, targets, PathBuf::from("."))
    }

    #[test]
    fn the_detected_installations_are_the_ones_the_environment_was_given() {
        let labview = LvTarget {
            version: 26.3,
            bitness: 64,
            path: PathBuf::from("LabVIEW 2026"),
        };
        let env = env_with("cache", ".lv-venv", vec![labview.clone()]);
        assert_eq!(targets(&env).unwrap().len(), 1);
        assert_eq!(targets(&env).unwrap()[0].path, labview.path);
        assert!(
            targets(&env_with("cache", ".lv-venv", Vec::new()))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn targets_lists_only_the_requested_bitness() {
        let installed = |bitness| LvTarget {
            version: 26.3,
            bitness,
            path: PathBuf::from(format!("LabVIEW 2026 {bitness}")),
        };
        let mut env = env_with("cache", ".lv-venv", vec![installed(64), installed(32)]);
        env.flags.labview_bitness = Some(64);
        let listed: Vec<String> = targets(&env).unwrap().iter().map(LvTarget::label).collect();
        assert_eq!(listed, [installed(64).label()]);
        assert!(listed[0].starts_with("LabVIEW 2026 (64-bit)"), "{listed:?}");

        env.flags.labview_bitness = None;
        assert_eq!(targets(&env).unwrap().len(), 2);
    }

    #[test]
    fn the_source_hint_is_valid_toml_for_a_folder_with_a_space_or_a_dot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("lvpm.toml"), "[project]\nname = \"p\"\n").unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        for folder in ["LabVIEW Packages", "pkgs.v2"] {
            std::fs::create_dir(cwd.join(folder)).unwrap();
            let env = OpEnv::new(
                &NullSink,
                env_with("cache", ".lv-venv", Vec::new()).config,
                Vec::new(),
                cwd.clone(),
            );
            let line = cache_add_source_hint(&env, &cwd.join(folder)).unwrap();
            let doc: toml_edit::DocumentMut = format!("[sources]\n{line}\n").parse().unwrap();
            let (_, source) = doc["sources"].as_table().unwrap().iter().next().unwrap();
            assert_eq!(source["path"].as_str(), Some(folder), "{line}");
        }
    }

    #[test]
    fn a_package_needs_a_newer_labview_only_when_its_minimum_is_above_the_targets() {
        let labview_2025 = LvTarget {
            version: 25.0,
            bitness: 64,
            path: PathBuf::from("LabVIEW 2025"),
        };
        let needing = |lv_min: Option<f64>| Entry {
            name: "alpha".into(),
            version: crate::version::Version::parse("1.0"),
            url: String::new(),
            md5: None,
            display_name: None,
            requires: Vec::new(),
            lv_min,
            source: String::new(),
            released: None,
            index_pin: None,
            imported_from: None,
        };
        assert_eq!(
            needs_newer_labview(&needing(Some(99.0)), &labview_2025),
            Some(2099)
        );
        assert_eq!(
            needs_newer_labview(&needing(Some(25.0)), &labview_2025),
            None
        );
        assert_eq!(needs_newer_labview(&needing(None), &labview_2025), None);

        let newest_first = [needing(Some(99.0)), needing(Some(20.0))];
        assert_eq!(
            resolvable(&newest_first, Some(&labview_2025)).and_then(|e| e.lv_min),
            Some(20.0),
            "the newest version the LabVIEW can take"
        );
        assert_eq!(
            resolvable(&newest_first, None).and_then(|e| e.lv_min),
            Some(99.0),
            "no LabVIEW gates nothing"
        );
        assert!(resolvable(&newest_first[..1], Some(&labview_2025)).is_none());
    }

    #[test]
    fn cache_add_takes_a_relative_path_from_the_environments_directory_not_the_processs() {
        use std::io::Write;

        let cwd = super::super::testing::scratch_dir("cache-add-cwd");
        std::fs::create_dir_all(cwd.join("pkgs")).unwrap();
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer
            .start_file("spec", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer
            .write_all(b"[Package]\nName=alpha\nVersion=1.0\n")
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        std::fs::write(cwd.join("pkgs").join("alpha-1.0.vip"), bytes).unwrap();

        let config = Config {
            log_dir: Default::default(),
            venv_title: Default::default(),
            cache: cwd.join("cache"),
            hooks_run: Vec::new(),
            local_sources: Vec::new(),
            venv_dir: PathBuf::from(".lv-venv"),
            ..Default::default()
        };
        let env = OpEnv::new(&NullSink, config, Vec::new(), cwd.clone());
        let imports = cache_add(&env, Path::new("pkgs")).unwrap();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].path, cwd.join("pkgs").join("alpha-1.0.vip"));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// A project that reads only `folders`, each holding (name, version,
    /// display name) packages, in a scratch directory the caller removes.
    fn catalog_env(tag: &str, folders: &[&[(&str, &str, &str)]]) -> (PathBuf, OpEnv<'static>) {
        use std::io::Write;

        let cwd = super::super::testing::scratch_dir(tag);
        let manifest = "[project]\nlabview = \">=2024\"\n\n[sources]\ndefaults = false\n";
        std::fs::write(cwd.join("lvpm.toml"), manifest).unwrap();
        let mut local_sources = Vec::new();
        for (i, packages) in folders.iter().enumerate() {
            let dir = cwd.join(format!("folder-{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            for (name, version, display) in packages.iter() {
                let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
                writer
                    .start_file("spec", zip::write::SimpleFileOptions::default())
                    .unwrap();
                let spec = format!(
                    "[Package]\nName={name}\nVersion={version}\nDisplay Name=\"{display}\"\n"
                );
                writer.write_all(spec.as_bytes()).unwrap();
                let bytes = writer.finish().unwrap().into_inner();
                std::fs::write(dir.join(format!("{name}-{version}.vip")), bytes).unwrap();
            }
            local_sources.push(dir);
        }
        let config = Config {
            log_dir: Default::default(),
            venv_title: Default::default(),
            cache: cwd.join("cache"),
            hooks_run: Vec::new(),
            local_sources,
            venv_dir: PathBuf::from(".lv-venv"),
            ..Default::default()
        };
        let env = OpEnv::new(&NullSink, config, Vec::new(), cwd.clone());
        (cwd, env)
    }

    fn rows(catalog: &Catalog) -> Vec<String> {
        let row = |e: &Entry| format!("{} {}", e.name, e.version);
        catalog.entries.iter().map(row).collect()
    }

    #[test]
    fn the_catalog_lists_each_name_from_its_first_source_by_name_then_newest_first() {
        let (cwd, env) = catalog_env(
            "catalog-all",
            &[
                &[
                    ("beta", "0.1", "Beta"),
                    ("alpha", "1.0", "Alpha"),
                    ("alpha", "1.5", "Alpha"),
                ],
                &[("alpha", "2.0", "Alpha"), ("gamma", "3.0", "Gamma")],
            ],
        );
        let catalog = catalog(&env, None).unwrap();
        // alpha 2.0 is shadowed: the first folder already lists alpha.
        assert_eq!(
            rows(&catalog),
            ["alpha 1.5", "alpha 1.0", "beta 0.1", "gamma 3.0"]
        );
        let folder = |i: usize| {
            cwd.join(format!("folder-{i}"))
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(catalog.entries[0].source, folder(0));
        assert_eq!(catalog.entries[3].source, folder(1));
        assert_eq!(catalog.sources, [folder(0), folder(1)]);
        assert!(catalog.failed.is_empty());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn a_query_narrows_the_catalog_by_name_or_display_name_in_any_case() {
        let packages = [("alpha", "1.0", "Alpha Tools"), ("beta", "0.1", "Beta")];
        let (cwd, env) = catalog_env("catalog-query", &[&packages]);
        for query in ["alp", "ALP", "tools"] {
            let catalog = catalog(&env, Some(query)).unwrap();
            assert_eq!(rows(&catalog), ["alpha 1.0"], "{query}");
        }
        assert!(catalog(&env, Some("zzz")).unwrap().entries.is_empty());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn a_source_that_cannot_be_read_is_named_and_the_others_are_still_listed() {
        let (cwd, mut env) = catalog_env("catalog-failed", &[&[("beta", "0.1", "Beta")]]);
        let missing = cwd.join("missing");
        env.config.local_sources.insert(0, missing.clone());
        let catalog = catalog(&env, None).unwrap();
        assert_eq!(rows(&catalog), ["beta 0.1"]);
        assert_eq!(catalog.failed.len(), 1);
        assert_eq!(catalog.failed[0].0, missing.to_string_lossy());
        assert!(catalog.failed[0].1.contains("is not a directory"));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn one_unread_source_beside_an_empty_one_is_not_an_error() {
        let (cwd, mut env) = catalog_env("catalog-failed-empty", &[&[]]);
        env.config.local_sources.insert(0, cwd.join("missing"));
        let catalog = catalog(&env, None).unwrap();
        assert!(catalog.entries.is_empty());
        assert_eq!(catalog.failed.len(), 1);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn names_sort_ignoring_case() {
        let packages = [("Beta", "0.1", "Beta"), ("alpha", "1.0", "Alpha")];
        let (cwd, env) = catalog_env("catalog-case", &[&packages]);
        assert_eq!(
            rows(&catalog(&env, None).unwrap()),
            ["alpha 1.0", "Beta 0.1"]
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn names_differing_in_a_non_ascii_letters_case_are_two_packages() {
        let packages = [("ärger", "2.0", "Ärger"), ("Ärger", "1.0", "Ärger")];
        let (cwd, env) = catalog_env("catalog-non-ascii", &[&packages]);
        assert_eq!(
            rows(&catalog(&env, None).unwrap()),
            ["Ärger 1.0", "ärger 2.0"]
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn imported_packages_are_listed_when_every_source_fails() {
        let (cwd, mut env) = catalog_env("catalog-imported", &[&[("alpha", "1.0", "Alpha")]]);
        cache_add(&env, &cwd.join("folder-0").join("alpha-1.0.vip")).unwrap();
        env.config.local_sources = vec![cwd.join("missing")];
        let catalog = catalog(&env, None).unwrap();
        assert_eq!(rows(&catalog), ["alpha 1.0"]);
        assert_eq!(catalog.entries[0].source, crate::index::CACHE_SOURCE);
        assert_eq!(catalog.failed.len(), 1);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn the_catalog_fails_when_no_source_can_be_read() {
        let (cwd, mut env) = catalog_env("catalog-none-read", &[]);
        env.config.local_sources = vec![cwd.join("missing")];
        let why = catalog(&env, None).unwrap_err().to_string();
        assert!(why.starts_with("no package source could be read"), "{why}");
        assert!(why.contains("missing"), "{why}");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn an_empty_catalog_still_names_the_sources_it_asked() {
        let (cwd, env) = catalog_env("catalog-empty", &[&[]]);
        let catalog = catalog(&env, None).unwrap();
        assert!(catalog.entries.is_empty());
        assert_eq!(catalog.sources, [cwd.join("folder-0").to_string_lossy()]);
        assert!(catalog.failed.is_empty());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn a_setting_is_read_from_the_environments_config_not_the_machines() {
        let env = env_with("the-cache", ".the-venv", Vec::new());
        assert_eq!(config_get(&env, "venv.dir").unwrap(), [".the-venv"]);
        assert_eq!(
            config_get(&env, "sources.local").unwrap(),
            ["packages-a", "packages-b"]
        );
        let cache = config_get(&env, "cache").unwrap();
        assert_eq!(cache, [PathBuf::from("the-cache").to_string_lossy()]);
        let why = config_get(&env, "nothing").unwrap_err().to_string();
        assert!(why.starts_with("unknown config key \"nothing\""), "{why}");
    }

    #[test]
    fn info_reads_the_newest_version_or_the_one_asked_for() {
        let packages = [("alpha", "1.0", "Old Alpha"), ("ALPHA", "2.0", "New Alpha")];
        let (cwd, env) = catalog_env("info-versions", &[&packages]);
        let newest = info(&env, "alpha").unwrap();
        assert_eq!(newest.spec.display_name.as_deref(), Some("New Alpha"));
        let versions: Vec<String> = newest
            .versions
            .iter()
            .map(|e| e.version.to_string())
            .collect();
        assert_eq!(versions, ["2.0", "1.0"]);
        let chosen = info(&env, "alpha@1.0").unwrap();
        assert_eq!(chosen.entry.version.to_string(), "1.0");
        assert_eq!(chosen.spec.display_name.as_deref(), Some("Old Alpha"));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn info_reads_the_version_as_install_does() {
        let packages = [("alpha", "1.0", "Old Alpha"), ("alpha", "2.0", "New Alpha")];
        let (cwd, env) = catalog_env("info-constraint", &[&packages]);
        let version = |arg: &str| info(&env, arg).unwrap().entry.version.to_string();
        assert_eq!(version("alpha@>=1.0"), "2.0");
        assert_eq!(version("alpha@*"), "2.0");
        let why = info(&env, "alpha@>=3.0").unwrap_err().to_string();
        assert_eq!(why, "alpha has no version >=3.0; it has 2.0, 1.0");
        // Refused before any source is read, as `install` refuses it.
        for arg in ["alpha@<2.0", "nothing@<2.0"] {
            let why = info(&env, arg).unwrap_err().to_string();
            assert!(why.starts_with("unsupported version constraint"), "{why}");
        }
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn info_names_the_sources_it_could_not_read() {
        let (cwd, mut env) = catalog_env("info-unread", &[&[("alpha", "1.0", "Alpha")]]);
        let missing = cwd.join("missing");
        env.config.local_sources.push(missing.clone());
        let unread = format!("\ncould not read {}: ", missing.to_string_lossy());
        for arg in ["nothing", "alpha@9.9"] {
            let why = info(&env, arg).unwrap_err().to_string();
            assert!(why.contains(&unread), "{why}");
        }
        let found = info(&env, "alpha").unwrap();
        assert_eq!(found.failed.len(), 1);
        assert_eq!(found.failed[0].0, missing.to_string_lossy());
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn info_on_an_unknown_name_or_version_says_what_there_is() {
        let (cwd, env) = catalog_env("info-unknown", &[&[("alpha", "1.0", "Alpha")]]);
        let folder = cwd.join("folder-0").to_string_lossy().into_owned();
        let why = info(&env, "alp").unwrap_err().to_string();
        assert_eq!(why, format!("no package named \"alp\" in:\n  {folder}"));
        let why = info(&env, "alpha@9.9").unwrap_err().to_string();
        assert_eq!(why, "alpha has no version 9.9; it has 1.0");
        let why = info(&env, "alpha@").unwrap_err().to_string();
        assert_eq!(why, "a constraint is expected after \"@\" in \"alpha@\"");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn info_reads_nothing_from_an_index_entry_whose_url_is_not_its_publishers_release() {
        let scratch = std::env::temp_dir().join(format!("lvpm-query-index-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).unwrap();
        let file = scratch.join("local.lvpkg");
        std::fs::write(&file, b"bytes").unwrap();
        let env = env_with(
            &scratch.join("cache").to_string_lossy(),
            ".lv-venv",
            Vec::new(),
        );
        let mut listed = Entry {
            name: "alpha".into(),
            version: crate::version::Version::parse("1.0"),
            url: file.to_string_lossy().into_owned(),
            source: "github-index:o/r".into(),
            ..Entry::default()
        };
        listed.index_pin = Some(index::IndexPin {
            sha256: crate::cache::sha256_hex(b"bytes"),
            publisher: "someone/alpha".into(),
            host: crate::git_host::GitHostKind::GitHub,
        });
        let why = archive_bytes(&env, &listed).unwrap_err();
        assert!(why.is::<crate::errors::IndexUrlRefused>(), "{why:#}");
        std::fs::remove_dir_all(scratch).ok();
    }

    #[test]
    fn a_list_inside_a_project_with_a_venv_lists_the_venv_and_says_so() {
        use crate::ops::testing::{Recorded, env_on, scratch_dir, venv_in};
        let repo = scratch_dir("list-venv");
        let store = venv_in(&repo).store().store_dir();
        std::fs::create_dir_all(&store).unwrap();
        let record = serde_json::json!({
            "name": "alpha", "version": "1.0", "display_name": null, "installed_at": 0,
            "target": "venv", "files": [], "skipped_hooks": ["PostInstall=b.vi"],
        });
        std::fs::write(store.join("alpha.json"), record.to_string()).unwrap();

        let sink = Recorded::default();
        let (installed, in_venv) = list(&env_on(&sink, &repo)).unwrap();
        assert_eq!(installed.len(), 1);
        assert!(in_venv);
        let selected = sink
            .events()
            .iter()
            .filter(|e| matches!(e, Event::VenvSelected { .. }))
            .count();
        assert_eq!(selected, 1, "one destination() call");
        std::fs::remove_dir_all(&repo).ok();
    }
    #[test]
    fn a_list_at_a_labview_version_alone_reads_the_installation() {
        use crate::ops::testing::{FakeInstallation, Recorded, env_on, scratch_dir};
        let dir = scratch_dir("list-version-alone");
        let fake = FakeInstallation::new(&dir);
        fake.with_package("alpha");
        let sink = Recorded::default();
        let mut env = env_on(&sink, &dir);
        fake.place(&mut env);
        env.flags.labview_version = Some("2099".into());

        let (installed, in_venv) = list(&env).unwrap();
        assert_eq!(installed.len(), 1);
        assert!(!in_venv);
        std::fs::remove_dir_all(&dir).ok();
    }
}
