//! `lvpm init`: a folder becomes a project.
//!
//! All checks come first and write nothing; then `lvpm.toml` is written once,
//! with `create_new`, so a manifest that appears after the check is refused too.

use super::env::OpEnv;
use crate::errors::InitError;
use crate::events::{AddedDependency, Event, Retarget, SourceKind};
use crate::git::{self, Runner};
use crate::lockfile::constraint_text;
use crate::manifest_edit::DependencyTable;
use crate::project::Constraint;
use crate::target::LvTarget;
use crate::venv::{self, Venv};
use crate::vipm_interop::Converted;
use crate::{manifest_edit, paths, project, vipc, vipm_interop};
use anyhow::anyhow;
use serde::Serialize;
use std::cmp::Reverse;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table};

/// The version a new project starts at.
const FIRST_VERSION: &str = "0.1.0";

/// What `init` made.
#[derive(Debug, Clone, Serialize)]
pub struct Initialized {
    /// The `lvpm.toml` it wrote.
    pub manifest: PathBuf,
    /// The year its `labview` states, if it has one.
    pub labview: Option<u32>,
    /// The venv bound to that LabVIEW, or why there is none.
    pub venv: Result<Venv, VenvSkip>,
}

/// Why `init` made no venv. The folder is set up all the same.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VenvSkip {
    pub why: String,
}

/// What `--from` read: the one input `run` takes, whatever file made it.
#[derive(Debug, Clone, Default)]
pub struct Seed {
    pub name: Option<String>,
    pub version: Option<String>,
    /// The source file's LabVIEW year, used by `init` for its report and by
    /// `import` from `vipm.toml` as a minimum when the manifest has none.
    pub source_labview: Option<u32>,
    /// `[dependencies]`: name, constraint as `lvpm.toml` writes it.
    pub deps: Vec<(String, String)>,
    /// `[dev-dependencies]`.
    pub dev_deps: Vec<(String, String)>,
    /// How many packages the source marks as another's dependency and so left out.
    pub skipped: usize,
    /// `[nipm.dependencies]` as the source wrote it, carried over as written.
    pub nipm: Option<Table>,
    /// The fields of the source that `lvpm.toml` has no use for, when its reader
    /// reports them.
    pub unused: Option<Vec<String>>,
    /// Packages the source file carries, to be extracted into the project.
    pub embedded: Vec<Embedded>,
    /// Packages the source file says it carries and does not: `(name, version)`.
    pub not_embedded: Vec<(String, String)>,
}

/// A package archive inside the `--from` file.
#[derive(Debug, Clone)]
pub struct Embedded {
    pub name: String,
    pub version: String,
    /// Where the archive came from: the `.vipc`'s resolved path, `!/` and
    /// the entry, for example `C:\work\p.vipc!/Packages/x-1.0.vip`.
    pub label: String,
    pub bytes: Vec<u8>,
}

/// The LabVIEW the manifest names, and how to choose another installation.
#[derive(Debug, PartialEq)]
struct Choice {
    year: Option<u32>,
    /// Where the installation of that year is, when it is installed.
    path: Option<PathBuf>,
    /// Every installation, newest first.
    installed: Vec<String>,
    retarget: Option<Retarget>,
}

/// `--labview-version`'s `flag` year, else the newest installation's. Of two
/// bitnesses of one year the 64-bit one wins, whatever order `targets` is in.
///
/// `retarget` is the first installation that is not the chosen one, so with a
/// flag year that is not installed it is the newest; it is `None` with only one
/// installation. A flag year that is not installed is still the year written.
fn choose_labview(targets: &[LvTarget], flag: Option<u32>) -> Choice {
    let mut ranked: Vec<&LvTarget> = targets.iter().collect();
    ranked.sort_by_key(|t| Reverse((t.year(), t.bitness)));
    let (mut chosen, mut other) = (None, None);
    for &target in &ranked {
        if chosen.is_none() && flag.is_none_or(|year| target.year() == year) {
            chosen = Some(target);
        } else if other.is_none() {
            other = Some(target);
        }
    }
    let year = flag.or(chosen.map(LvTarget::year));
    let retarget =
        other
            .filter(|_| ranked.len() > 1)
            .map(|other| match Some(other.year()) == year {
                true => Retarget::Path(other.path.clone()),
                false => Retarget::Year(other.year()),
            });
    Choice {
        year,
        path: chosen.map(|t| t.path.clone()),
        installed: ranked.iter().map(|t| installation_label(t)).collect(),
        retarget,
    }
}

/// How an installation is told apart in what `init` says: `2026 (64-bit)`.
fn installation_label(target: &LvTarget) -> String {
    format!("{} ({}-bit)", target.year(), target.bitness)
}

/// Write an `lvpm.toml` in the project root — `--project`, else the directory
/// the command ran in — named after its folder, unless `from` is a `vipm.toml`, whose
/// `[project]` gives the name and version. `labview` is `--labview-version`
/// when given, else the newest LabVIEW installed, and left out when there is none.
/// `from` (`--from`, relative to the working directory) adds the packages that file
/// chose as dependencies (a `vipm.toml` also gives its `[dev-dependencies]` and
/// `[nipm.dependencies]`); its own LabVIEW is reported and never used. Once the
/// manifest is written (the archives `from` holds are extracted into a project folder
/// first, and `[sources]` names it),
/// `git` makes the repository (the op does not know how git is run) and a
/// venv is bound to the chosen LabVIEW when it can be.
pub fn run(env: &OpEnv, from: Option<&Path>, runner: Runner) -> Result<Initialized, InitError> {
    let root = match &env.flags.project {
        Some(dir) => paths::resolve(&env.cwd, dir),
        None => paths::clean(&env.cwd),
    };
    if !root.is_dir() {
        return Err(InitError::ProjectMissing { dir: root });
    }
    let manifest = root.join(project::FILE_NAME);
    if manifest.exists() {
        return Err(InitError::ManifestExists { path: manifest });
    }
    let flag = env
        .flags
        .labview_version
        .as_deref()
        .map(|value| {
            project::labview_year(value).map_err(|_| InitError::BadLabview {
                value: value.to_string(),
            })
        })
        .transpose()?;
    let (mut seed, source_kind) = match from {
        Some(from) => read_source(&env.cwd, from, false).map(|(seed, kind)| (seed, Some(kind)))?,
        None => (Seed::default(), None),
    };
    let plan = match from {
        Some(from) => plan_extraction(env, &root, from, None, std::mem::take(&mut seed.embedded))?,
        None => None,
    };
    let choice = choose_labview(&env.pickable()?, flag);

    let mut text = manifest_text(&root, choice.year, &seed)?;
    let source = match &plan {
        Some(plan) => {
            let (edited, key) = manifest_edit::set_path_source(&text, &plan.folder)?;
            text = edited;
            // The archives first, so the manifest never names a folder that is not there.
            extract(plan)?;
            Some(key)
        }
        None => None,
    };
    write_new(&manifest, &text)?;
    env.sink.emit(Event::InitManifestWritten {
        path: manifest.clone(),
        labview: choice.year,
        installed: choice.installed,
        retarget: choice.retarget,
        source_labview: seed.source_labview,
        source_kind,
    });
    if choice.year.is_none() {
        env.sink.emit(Event::InitNoLabview);
    }
    if let Some(from) = from {
        let from = from.display().to_string();
        env.sink.emit(Event::InitDependenciesAdded {
            from: from.clone(),
            added: seed
                .deps
                .into_iter()
                .map(|(name, constraint)| AddedDependency { name, constraint })
                .collect(),
            skipped: seed.skipped,
        });
        if let Some(unused) = seed.unused {
            // Init carries the dev-dependencies, so the converter's line about them holds.
            env.sink.emit(Event::VipmManifestConverted {
                path: PathBuf::from(&from),
                unused,
                labview: None,
                dev_dependencies: seed.dev_deps.len(),
            });
        }
        report_extraction(env, &from, plan.as_ref().zip(source), seed.not_embedded);
    }
    write_gitignore(env, &root);
    env.sink.emit(Event::InitGit {
        outcome: git::init(&root, runner),
    });
    let venv = make_venv(env, &root, choice.year, choice.path.as_deref());
    Ok(Initialized {
        manifest,
        labview: choice.year,
        venv,
    })
}

/// What the file `--from` names says, and what kind of file it is. The kind is
/// told from the file's name before the file is opened, so this `match` is where
/// another kind of file gets its reader. `from` is looked for from `cwd`; the
/// errors name it as it was typed.
fn read_source(cwd: &Path, from: &Path, all: bool) -> Result<(Seed, SourceKind), InitError> {
    let file = from.display().to_string();
    let name = from
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let path = paths::resolve(cwd, from);
    match name.as_str() {
        n if n.ends_with(".dragon") => Err(InitError::DragonFile { file }),
        _ if vipm_interop::is_toml(from) => read_vipm_toml(&path, &file)
            .map(|seed| (seed, SourceKind::VipmToml))
            .map_err(bad_source),
        _ => read_vipc(&path, &file, all)
            .map(|seed| (seed, SourceKind::Vipc))
            .map_err(bad_source),
    }
}

fn bad_source(why: anyhow::Error) -> InitError {
    InitError::BadSource {
        why: format!("{why:#}"),
    }
}

/// The `vipm.toml` at `path`. The text is read once: the converter takes the
/// project and its packages from it, and `[nipm.dependencies]`, which the
/// converter only names, is lifted from it as it was written.
fn read_vipm_toml(path: &Path, file: &str) -> anyhow::Result<Seed> {
    let text =
        std::fs::read_to_string(path).map_err(|why| anyhow!("{file}: cannot be read: {why}"))?;
    // The TOML parser's own messages end in a newline.
    let refused = |why: String| anyhow!("{file}: {}", why.trim_end());
    let Converted { project, unused } =
        vipm_interop::parse_toml(&text).map_err(|why| refused(format!("{why:#}")))?;
    // A value that is not a year is not reported or used.
    let source_labview = project
        .labview
        .as_deref()
        .and_then(|value| project::labview_year(value).ok());
    let doc: DocumentMut = text
        .parse()
        .map_err(|why: toml_edit::TomlError| refused(why.to_string()))?;
    let as_text = |entries: Vec<(String, Constraint)>| -> Vec<(String, String)> {
        entries
            .into_iter()
            .map(|(name, constraint)| (name, constraint_text(&constraint)))
            .collect()
    };
    Ok(Seed {
        name: project.name,
        version: project.version,
        source_labview,
        deps: as_text(project.dependencies),
        dev_deps: as_text(project.dev_dependencies),
        nipm: doc
            .get("nipm")
            .and_then(|nipm| nipm.get("dependencies"))
            .and_then(|table| table.clone().into_table().ok()),
        unused: Some(unused),
        ..Seed::default()
    })
}

/// The `.vipc` at `path`, with the archives it holds. Taking them is part of
/// the check, so a bad one fails before anything is written. With `all`, the
/// packages VIPM lists only as another's dependency are taken too.
fn read_vipc(path: &Path, file: &str, all: bool) -> anyhow::Result<Seed> {
    let mut vipc = vipc::read(path, file)?;
    if all {
        vipc.packages.iter_mut().for_each(|p| p.dependency = false);
    }
    let mut seed = vipc.seed();
    vipc.embed(path, file, &mut seed)?;
    Ok(seed)
}

/// The archives a `.vipc` carries and the project folder they are extracted
/// into (ADR 11, point 11).
struct Extraction {
    /// The folder as `[sources]` writes it: relative to `lvpm.toml`, `/` between steps.
    folder: String,
    /// Each archive with the file it is written to.
    files: Vec<(PathBuf, Embedded)>,
}

impl Extraction {
    /// `folder/name` of each archive.
    fn names(&self) -> Vec<String> {
        let name = |(file, _): &(PathBuf, Embedded)| {
            file.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        self.files
            .iter()
            .map(|f| format!("{}/{}", self.folder, name(f)))
            .collect()
    }
}

/// Where the archives `embedded` go, with nothing written. The folder is
/// `extract_to` (it must be inside the project), else the `.vipc`'s own folder
/// when that is inside the project and not the project's own, else `packages`.
/// A file already there with other bytes is refused.
fn plan_extraction(
    env: &OpEnv,
    root: &Path,
    from: &Path,
    extract_to: Option<&Path>,
    embedded: Vec<Embedded>,
) -> Result<Option<Extraction>, InitError> {
    if embedded.is_empty() {
        return Ok(None);
    }
    // A step that is not a plain name (`..`) is not inside, however it ends.
    let inside = |dir: &Path| -> Option<String> {
        let steps: Option<Vec<&str>> = dir
            .strip_prefix(root)
            .ok()?
            .components()
            .map(|step| match step {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect();
        Some(steps?.join("/")).filter(|folder| !folder.is_empty())
    };
    let folder = match extract_to {
        Some(dir) => {
            inside(&paths::resolve(&env.cwd, dir)).ok_or_else(|| InitError::ExtractOutside {
                dir: dir.display().to_string(),
            })?
        }
        None => paths::resolve(&env.cwd, from)
            .parent()
            .and_then(inside)
            .unwrap_or_else(|| "packages".to_string()),
    };
    // The text is inside; a link or junction on the way may still lead out.
    let mut ancestor = root.join(&folder);
    while !ancestor.exists() && ancestor.pop() {}
    let stays_inside = std::fs::canonicalize(&ancestor)
        .ok()
        .zip(std::fs::canonicalize(root).ok())
        .is_some_and(|(found, root)| found.starts_with(root));
    if !stays_inside {
        return Err(InitError::ExtractOutside { dir: folder });
    }
    let mut files = Vec::new();
    for archive in embedded {
        // Built from the listing, which the zip entry was matched against, never from
        // the entry's own path: an entry like `..\x.vip` must not leave the folder.
        let name = format!("{}-{}.vip", archive.name, archive.version);
        let file = root.join(&folder).join(&name);
        if std::fs::read(&file).is_ok_and(|have| have != archive.bytes) {
            return Err(InitError::ExtractConflict {
                file: format!("{folder}/{name}"),
            });
        }
        files.push((file, archive));
    }
    Ok(Some(Extraction { folder, files }))
}

/// Write the archives that are not there yet.
fn extract(plan: &Extraction) -> Result<(), InitError> {
    for (file, archive) in &plan.files {
        if !file.is_file() {
            let dir = file.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(dir)
                .map_err(|why| anyhow!("{}: cannot be made: {why}", dir.display()))?;
            // Staged and renamed, so a failed write never leaves a truncated archive
            // that the next run would call a conflict.
            let staged = paths::staging_path(file);
            std::fs::write(&staged, &archive.bytes)
                .and_then(|()| std::fs::rename(&staged, file))
                .map_err(|why| {
                    let _ = std::fs::remove_file(&staged);
                    anyhow!("{}: cannot be written: {why}", file.display())
                })?;
        }
    }
    Ok(())
}

/// Say what was extracted and which archives the source did not carry. The
/// manifest is written by now.
fn report_extraction(
    env: &OpEnv,
    from: &str,
    extracted: Option<(&Extraction, String)>,
    not_embedded: Vec<(String, String)>,
) {
    if let Some((plan, source)) = extracted {
        env.sink.emit(Event::InitArchivesExtracted {
            from: from.to_string(),
            source,
            folder: plan.folder.clone(),
            files: plan.names(),
        });
    }
    for (name, version) in not_embedded {
        env.sink.emit(Event::InitPackageNotEmbedded {
            name,
            version,
            from: from.to_string(),
        });
    }
}

/// The text of the new `lvpm.toml`: the skeleton (named and versioned as the seed
/// says, else after the folder at the first version), then each of the seed's
/// dependencies, its `[dev-dependencies]` and its `[nipm.dependencies]`.
fn manifest_text(root: &Path, year: Option<u32>, seed: &Seed) -> Result<String, InitError> {
    let name = seed
        .name
        .clone()
        .unwrap_or_else(|| manifest_edit::folder_name(root));
    let version = seed.version.as_deref().unwrap_or(FIRST_VERSION);
    let mut text = manifest_edit::skeleton(&name, Some(version), year);
    for (table, entries) in [
        (DependencyTable::Dependencies, &seed.deps),
        (DependencyTable::DevDependencies, &seed.dev_deps),
    ] {
        for (name, constraint) in entries {
            text = manifest_edit::set(&text, &table, name, constraint)?;
        }
    }
    match &seed.nipm {
        Some(nipm) => with_nipm_dependencies(&text, nipm),
        None => Ok(text),
    }
}

/// `text` with `[nipm.dependencies]` as `dependencies` has it, at the end.
fn with_nipm_dependencies(text: &str, dependencies: &Table) -> Result<String, InitError> {
    let mut doc: DocumentMut = text.parse().map_err(anyhow::Error::from)?;
    let mut nipm = Table::new();
    nipm.set_implicit(true);
    // The source's header position would otherwise sort it above the skeleton's tables.
    let mut dependencies = dependencies.clone();
    dependencies.set_position(None);
    nipm.insert("dependencies", Item::Table(dependencies));
    doc.insert("nipm", Item::Table(nipm));
    Ok(doc.to_string())
}

/// What `import` wrote into `lvpm.toml`, or would write on a dry run.
#[derive(Debug, Clone, Serialize)]
pub struct Imported {
    pub manifest: PathBuf,
    /// There was no `lvpm.toml`: the import makes it.
    pub created: bool,
    pub dry_run: bool,
    /// The VIPM LabVIEW pin to write as the project's minimum, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labview: Option<String>,
    /// Every package of the file, in the table it went to.
    pub saved: Vec<ImportedEntry>,
    /// `[nipm.dependencies]` entries added; one already there is kept.
    pub nipm_added: usize,
    /// How many packages VIPM lists only as another's dependency, left out.
    pub skipped: usize,
    /// The archives the file carries, as `folder/name`, extracted (or, on a dry
    /// run, to be extracted).
    pub extracted: Vec<String>,
}

/// One package as `import` left it in the manifest.
#[derive(Debug, Clone, Serialize)]
pub struct ImportedEntry {
    /// The table, as between brackets: `dependencies`, `dependency-groups.test`.
    pub table: String,
    pub name: String,
    pub constraint: String,
    /// What that table said for it before, when it had it.
    pub was: Option<String>,
}

/// `lvpm import FILE`: the packages a VIPM `.vipc` or `vipm.toml` chose, read
/// as `init --from` reads them, written into the project's `lvpm.toml` (made
/// when there is none) once. A VIPM LabVIEW year fills a missing minimum.
/// A package goes to `group` when given, else to
/// the table that already declares it, else `[dependencies]` (a vipm.toml's
/// dev-dependencies to `[dev-dependencies]`). `all` also takes a `.vipc`'s
/// packages VIPM lists only as another's dependency. The archives a `.vipc`
/// holds are extracted into a folder of the project (see [`plan_extraction`]),
/// and `[sources]` gets a path entry for it. Nothing is installed; with
/// `dry_run` nothing is written.
pub fn import(
    env: &OpEnv,
    file: &Path,
    all: bool,
    group: Option<&str>,
    extract_to: Option<&Path>,
    dry_run: bool,
) -> Result<Imported, InitError> {
    let typed = file.display().to_string();
    if all && vipm_interop::is_toml(file) {
        return Err(InitError::BadSource {
            why: format!("{typed}: --all is for a .vipc; a vipm.toml lists only what it chose"),
        });
    }
    if group.is_some_and(|g| g.trim().is_empty()) {
        return Err(InitError::BadSource {
            why: "--group needs a group name".to_string(),
        });
    }
    let root = match &env.flags.project {
        Some(dir) => paths::resolve(&env.cwd, dir),
        None => project::find_manifest(&paths::clean(&env.cwd))
            .and_then(|m| m.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| paths::clean(&env.cwd)),
    };
    if !root.is_dir() {
        return Err(InitError::ProjectMissing { dir: root });
    }
    let manifest = root.join(project::FILE_NAME);
    let created = !manifest.is_file();
    let (mut seed, source_kind) = read_source(&env.cwd, file, all)?;
    let plan = plan_extraction(
        env,
        &root,
        file,
        extract_to,
        std::mem::take(&mut seed.embedded),
    )?;
    let (before, existing) = match created {
        true => (None, None),
        false => {
            // A manifest lvpm cannot read is refused before any edit.
            let existing = env.read_manifest(&manifest)?;
            let text = std::fs::read_to_string(&manifest).map_err(anyhow::Error::from)?;
            (Some(text), Some(existing))
        }
    };
    let labview_year = match source_kind {
        SourceKind::VipmToml => seed.source_labview,
        _ => None,
    }
    .filter(|_| {
        existing
            .as_ref()
            .is_none_or(|project| project.labview.is_none())
    });
    let mut text = before.clone().unwrap_or_else(|| {
        let name = seed
            .name
            .clone()
            .unwrap_or_else(|| manifest_edit::folder_name(&root));
        let version = seed.version.as_deref().unwrap_or(FIRST_VERSION);
        manifest_edit::skeleton(&name, Some(version), labview_year)
    });
    if !created && let Some(year) = labview_year {
        text = manifest_edit::set_project_labview(&text, &format!(">={year}"))?;
    }
    let asked = group.map(|g| DependencyTable::from_flags(false, Some(g)));
    let mut saved = Vec::new();
    for (default, entries) in [
        (DependencyTable::Dependencies, &seed.deps),
        (DependencyTable::DevDependencies, &seed.dev_deps),
    ] {
        for (name, constraint) in entries {
            let declared = declared(&text, name)?;
            let table = match (&asked, &declared) {
                (Some(table), _) if default == DependencyTable::Dependencies => table.clone(),
                (_, Some((table, _, _))) => table.clone(),
                _ => default.clone(),
            };
            if let Some(existing) = &existing {
                project::refuse_old_form_edit(existing, &table, name)?;
            }
            // The manifest's own spelling, so a key differing only in case is
            // rewritten, not added beside it.
            let (key, was) = match declared {
                Some((t, key, was)) if t == table => (key, Some(was)),
                _ => (name.clone(), None),
            };
            text = manifest_edit::set(&text, &table, &key, constraint)?;
            saved.push(ImportedEntry {
                table: table.key(),
                name: key,
                constraint: constraint.clone(),
                was,
            });
        }
    }
    let nipm_added = match &seed.nipm {
        Some(nipm) => {
            let (merged, added) = merge_nipm(&text, nipm)?;
            text = merged;
            added
        }
        None => 0,
    };
    let source = match &plan {
        Some(plan) => {
            let (edited, key) = manifest_edit::set_path_source(&text, &plan.folder)?;
            text = edited;
            Some(key)
        }
        None => None,
    };
    if !dry_run {
        // The archives first, so the manifest never names a folder that is not there.
        if let Some(plan) = &plan {
            extract(plan)?;
        }
        if before.as_deref() != Some(text.as_str()) {
            match created {
                true => write_new(&manifest, &text)?,
                false => std::fs::write(&manifest, &text).map_err(anyhow::Error::from)?,
            }
        }
        report_extraction(env, &typed, plan.as_ref().zip(source), seed.not_embedded);
    }
    Ok(Imported {
        manifest,
        created,
        dry_run,
        labview: labview_year.map(|year| format!(">={year}")),
        saved,
        nipm_added,
        skipped: seed.skipped,
        extracted: plan.map(|plan| plan.names()).unwrap_or_default(),
    })
}

/// The table of `text` that declares `name`, the key it is written under
/// there, and its constraint.
fn declared(text: &str, name: &str) -> anyhow::Result<Option<(DependencyTable, String, String)>> {
    let project = project::parse(text)?;
    Ok(project.tables().find_map(|(table, lines)| {
        lines
            .iter()
            .find(|(key, _)| project::same_name(key, name))
            .map(|(key, constraint)| (table, key.clone(), constraint_text(constraint)))
    }))
}

/// `text` with each entry of `source` that its `[nipm.dependencies]` lacks
/// added at the end, and how many were added.
fn merge_nipm(text: &str, source: &Table) -> Result<(String, usize), InitError> {
    let mut doc: DocumentMut = text.parse().map_err(anyhow::Error::from)?;
    let nipm = doc.entry("nipm").or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let deps = nipm
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("[nipm] in lvpm.toml is not a table"))?
        .entry("dependencies")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("[nipm.dependencies] in lvpm.toml is not a table"))?;
    let mut added = 0;
    for (key, value) in source.iter() {
        // NI package names are case-insensitive: `NI-VISA` is `ni-visa`.
        if !deps.iter().any(|(have, _)| project::same_name(have, key)) {
            deps.insert(key, value.clone());
            added += 1;
        }
    }
    Ok((doc.to_string(), added))
}

/// The venv for the LabVIEW `year` names, bound to the installation at `path`
/// (by path, so the one `init` chose and said so of is the one bound, never
/// another of that year). Whatever stops it is a skip, in `venv::create`'s own
/// words when it is what said no.
fn make_venv(
    env: &OpEnv,
    root: &Path,
    year: Option<u32>,
    path: Option<&Path>,
) -> Result<Venv, VenvSkip> {
    let skip = |why: String| VenvSkip { why };
    let Some(year) = year else {
        return Err(skip("no LabVIEW found".into()));
    };
    let Some(path) = path else {
        // Under --labview-bitness only that bitness was looked at.
        let bitness_prefix = env
            .flags
            .labview_bitness
            .map(|b| format!("{b}-bit "))
            .unwrap_or_default();
        return Err(skip(format!(
            "{bitness_prefix}LabVIEW {year} is not installed"
        )));
    };
    venv::create(
        root,
        Some(&path.to_string_lossy()),
        None,
        &env.config.venv_dir,
        &env.targets,
        env.sink,
    )
    .map_err(|why| skip(format!("{why:#}")))
}

/// GitHub's LabVIEW.gitignore (CC0), github.com/github/gitignore.
const LABVIEW_GITIGNORE: &str = "\
# Libraries
*.lvlibp
*.llb

# Shared objects (inc. Windows DLLs)
*.dll
*.so
*.so.*
*.dylib

# Executables
*.exe

# Metadata
*.aliases
*.lvlps
*.lvprojstate
.cache/
*.UserState
";

/// A `.gitignore` in `root` that keeps LabVIEW's build output and metadata
/// and the venv out of git. One that is there already is the user's, and stays.
fn write_gitignore(env: &OpEnv, root: &Path) {
    let path = root.join(".gitignore");
    let failed = match manifest_edit::create_file(&path, &gitignore_text(&env.config.venv_dir)) {
        Err(why) if why.kind() == ErrorKind::AlreadyExists => return,
        Err(why) => Some(why.to_string()),
        Ok(()) => None,
    };
    env.sink.emit(Event::InitGitignore { path, failed });
}

/// The template, and the venv folder when it is inside the project: only
/// plain folder names, so `/x`, `C:\x` and `..\x` (outside) get no line.
fn gitignore_text(venv_dir: &Path) -> String {
    use std::path::Component;
    let mut text = LABVIEW_GITIGNORE.to_string();
    let parts: Option<Vec<_>> = venv_dir
        .components()
        .filter(|c| *c != Component::CurDir)
        .map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .collect();
    if let Some(parts) = parts.filter(|p| !p.is_empty()) {
        text.push_str(&format!("\n# lvpm's venv\n/{}/\n", parts.join("/")));
    }
    text
}

/// `text` as the file at `path`, which must not be there.
fn write_new(path: &Path, text: &str) -> Result<(), InitError> {
    manifest_edit::create_file(path, text).map_err(|why| match why.kind() {
        ErrorKind::AlreadyExists => InitError::ManifestExists {
            path: path.to_path_buf(),
        },
        _ => InitError::Other(anyhow!(why).context(format!("writing {}", path.display()))),
    })
}

#[cfg(test)]
mod tests {
    use super::super::testing::{Recorded, env, env_on, scratch_dir};
    use super::*;
    use crate::git::{GitOutcome, fake_output};
    use std::io;
    use std::process::{Command, Output};

    /// What a fake git answers.
    type Answer = fn() -> io::Result<Output>;

    /// A git that makes a repository.
    fn git_ok(_: &mut Command) -> io::Result<Output> {
        fake_output(0, "")
    }

    /// A git that must not be run: a test of a refusal passes it.
    fn no_git(_: &mut Command) -> io::Result<Output> {
        panic!("git must not be run")
    }

    /// An empty folder named `name`, below a scratch directory of its own.
    fn folder(tag: &str, name: &str) -> (PathBuf, PathBuf) {
        let scratch = scratch_dir(tag);
        let root = scratch.join(name);
        std::fs::create_dir_all(&root).unwrap();
        (scratch, root)
    }

    fn lv(year: u32, bitness: u8) -> LvTarget {
        LvTarget {
            version: f64::from(year - 2000),
            bitness,
            path: PathBuf::from(format!("LabVIEW {year} {bitness}-bit")),
        }
    }

    /// What `init` says and writes in an empty folder where exactly `targets`
    /// are installed, run with `flag` as `--labview-version`.
    struct Ran {
        events: Vec<Event>,
        manifest: String,
        done: Initialized,
        scratch: PathBuf,
    }

    impl Ran {
        fn init(tag: &str, targets: Vec<LvTarget>, flag: Option<&str>) -> Ran {
            let (scratch, root) = folder(tag, "App");
            let sink = Recorded::default();
            let mut env = env_on(&sink, &root);
            env.targets = targets;
            env.flags.labview_version = flag.map(String::from);
            let done = run(&env, None, &git_ok).unwrap();
            Ran {
                events: sink.events(),
                manifest: std::fs::read_to_string(&done.manifest).unwrap(),
                done,
                scratch,
            }
        }

        fn root(&self) -> &Path {
            self.done.manifest.parent().unwrap()
        }

        /// The one `InitManifestWritten`'s `(labview, installed, retarget)`.
        fn written(&self) -> (Option<u32>, Vec<String>, Option<Retarget>) {
            match &self.events[0] {
                Event::InitManifestWritten {
                    labview,
                    installed,
                    retarget,
                    ..
                } => (*labview, installed.clone(), retarget.clone()),
                other => panic!("the first event is the manifest: {other:?}"),
            }
        }
    }

    impl Drop for Ran {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.scratch);
        }
    }

    #[test]
    fn init_writes_the_skeleton_named_after_its_folder_and_says_so() {
        let (scratch, root) = folder("init-writes", "Serializer");
        let sink = Recorded::default();
        let mut env = env_on(&sink, &root);
        env.flags.labview_version = Some("2023".into());

        let done = run(&env, None, &git_ok).unwrap();

        assert_eq!(done.manifest, root.join("lvpm.toml"));
        assert_eq!(done.labview, Some(2023));
        assert_eq!(
            std::fs::read_to_string(&done.manifest).unwrap(),
            "[project]\nname = \"Serializer\"\nversion = \"0.1.0\"\nlabview = \">=2023\"\n\n[dependencies]\n"
        );
        assert_eq!(
            sink.events(),
            [
                Event::InitManifestWritten {
                    path: done.manifest.clone(),
                    labview: Some(2023),
                    installed: vec!["2026 (64-bit)".into()],
                    retarget: None,
                    source_labview: None,
                    source_kind: None,
                },
                Event::InitGitignore {
                    path: root.join(".gitignore"),
                    failed: None,
                },
                Event::InitGit {
                    outcome: GitOutcome::Initialized
                }
            ]
        );
        let gitignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
        assert!(
            gitignore.starts_with(
                "# Libraries
*.lvlibp
"
            ),
            "{gitignore}"
        );
        assert!(
            gitignore.ends_with(
                "
# lvpm's venv
/.lv-venv/
"
            ),
            "{gitignore}"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// The event `init` ended on, which is its git outcome.
    fn git_outcome(events: &[Event]) -> GitOutcome {
        match events.last() {
            Some(Event::InitGit { outcome }) => outcome.clone(),
            other => panic!("the last event is the git outcome: {other:?}"),
        }
    }

    #[test]
    fn git_is_run_once_in_the_root_after_the_manifest_is_written() {
        let (scratch, root) = folder("init-git-after", "App");
        let calls = std::cell::RefCell::new(Vec::new());
        let sink = Recorded::default();

        run(&env_on(&sink, &root), None, &|command: &mut Command| {
            calls.borrow_mut().push((
                command.get_current_dir().map(Path::to_path_buf),
                root.join("lvpm.toml").is_file(),
            ));
            fake_output(0, "")
        })
        .unwrap();

        assert_eq!(*calls.borrow(), [(Some(root.clone()), true)]);
        assert_eq!(git_outcome(&sink.events()), GitOutcome::Initialized);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn git_missing_or_failing_is_reported_and_leaves_the_manifest_and_an_ok() {
        let answers: [(Answer, GitOutcome); 2] = [
            (
                || Err(io::Error::from(io::ErrorKind::NotFound)),
                GitOutcome::GitMissing,
            ),
            (
                || fake_output(128, "fatal: permission"),
                GitOutcome::Failed {
                    why: "fatal: permission".into(),
                },
            ),
        ];
        for (answer, outcome) in answers {
            let (scratch, root) = folder("init-git-warns", "App");
            let sink = Recorded::default();

            let done = run(&env_on(&sink, &root), None, &|_: &mut Command| answer()).unwrap();

            assert!(done.manifest.is_file(), "{outcome:?}");
            assert_eq!(git_outcome(&sink.events()), outcome);
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn inside_a_work_tree_git_is_not_run_and_the_top_is_reported() {
        let (scratch, repo) = folder("init-git-inside", "Repo");
        std::fs::create_dir(repo.join(".git")).unwrap();
        let app = repo.join("app");
        std::fs::create_dir(&app).unwrap();
        let sink = Recorded::default();

        run(&env_on(&sink, &app), None, &no_git).unwrap();

        assert_eq!(
            git_outcome(&sink.events()),
            GitOutcome::InsideWorkTree { top: repo }
        );
        assert!(!app.join(".git").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_refusal_runs_no_git_and_makes_no_venv() {
        let (scratch, root) = folder("init-refusal-no-git", "Taken");
        std::fs::write(root.join("lvpm.toml"), "# mine\n").unwrap();
        let calls = std::cell::Cell::new(0);

        let why = run(&env(&root), None, &|_: &mut Command| {
            calls.set(calls.get() + 1);
            fake_output(0, "")
        })
        .unwrap_err();

        assert!(matches!(why, InitError::ManifestExists { .. }), "{why:?}");
        assert_eq!(calls.get(), 0);
        assert!(!root.join(".lv-venv").exists());
        assert!(!root.join(".git").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_venv_is_bound_to_the_chosen_labview_and_found_again_through_the_binding() {
        let targets = vec![lv(2026, 64), lv(2025, 64)];
        let ran = Ran::init("init-venv-bound", targets.clone(), None);

        let made = ran.done.venv.clone().unwrap();

        assert_eq!(made.target.path, lv(2026, 64).path);
        assert_eq!(made.dir, ran.root().join(".lv-venv"));
        let found = venv::load(ran.root(), Path::new(".lv-venv"), &targets).unwrap();
        assert_eq!(found.target.path, lv(2026, 64).path);
    }

    #[test]
    fn the_venv_binds_the_installation_init_chose_not_the_first_of_its_year() {
        let mut newer_32_bit = lv(2026, 32);
        newer_32_bit.version = 26.3;
        let ran = Ran::init("init-venv-by-path", vec![newer_32_bit, lv(2026, 64)], None);

        let made = ran.done.venv.clone().unwrap();

        assert_eq!(
            (made.target.bitness, made.target.path),
            (64, lv(2026, 64).path)
        );
    }

    #[test]
    fn a_venv_that_cannot_be_made_is_a_skip_with_its_reason_and_init_still_succeeds() {
        let cases = [
            (vec![lv(2023, 64)], None, "2024 Q1"),
            (
                vec![lv(2026, 64)],
                Some("2025"),
                "LabVIEW 2025 is not installed",
            ),
            (Vec::new(), None, "no LabVIEW found"),
        ];
        for (targets, flag, why) in cases {
            let ran = Ran::init("init-venv-skip", targets, flag);

            let skip = ran.done.venv.clone().unwrap_err();

            assert!(skip.why.contains(why), "{why:?} is not in {:?}", skip.why);
            assert!(!ran.root().join(".lv-venv").exists(), "{why}");
        }
    }

    #[test]
    fn a_skip_under_a_bitness_names_it() {
        let (_scratch, root) = folder("init-venv-skip-bits", "App");
        let sink = Recorded::default();
        let mut env = env_on(&sink, &root);
        env.targets = vec![lv(2025, 64), lv(2026, 32)];
        env.flags.labview_version = Some("2025".into());
        env.flags.labview_bitness = Some(32);

        let skip = run(&env, None, &git_ok).unwrap().venv.unwrap_err();

        assert_eq!(skip.why, "32-bit LabVIEW 2025 is not installed");
    }

    #[test]
    fn a_venv_that_is_already_there_is_kept_and_init_says_so() {
        let (scratch, root) = folder("init-venv-there", "App");
        let binding = root.join(".lv-venv").join("venv.json");
        std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
        std::fs::write(&binding, "{\"mine\":1}").unwrap();

        let done = run(&env(&root), None, &git_ok).unwrap();

        let skip = done.venv.unwrap_err();
        assert!(skip.why.contains("already has a venv"), "{}", skip.why);
        assert_eq!(std::fs::read_to_string(&binding).unwrap(), "{\"mine\":1}");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_newest_is_chosen_and_the_next_year_is_offered() {
        let ran = Ran::init(
            "init-newest",
            vec![lv(2026, 64), lv(2025, 64), lv(2024, 64)],
            None,
        );

        assert_eq!(
            ran.written(),
            (
                Some(2026),
                vec![
                    "2026 (64-bit)".into(),
                    "2025 (64-bit)".into(),
                    "2024 (64-bit)".into()
                ],
                Some(Retarget::Year(2025))
            )
        );
        assert!(
            ran.manifest.contains("labview = \">=2026\""),
            "{}",
            ran.manifest
        );
        assert_eq!(ran.done.labview, Some(2026));
    }

    #[test]
    fn the_newest_is_chosen_whatever_order_the_installations_come_in() {
        let ran = Ran::init("init-order-in", vec![lv(2024, 64), lv(2026, 64)], None);

        assert_eq!(ran.written().0, Some(2026));
        assert_eq!(ran.written().2, Some(Retarget::Year(2024)));
    }

    #[test]
    fn a_labview_version_overrides_the_newest_and_offers_the_newest_instead() {
        let ran = Ran::init("init-flag", vec![lv(2026, 64), lv(2025, 64)], Some("2025"));

        assert_eq!(ran.written().0, Some(2025));
        assert!(
            ran.manifest.contains("labview = \">=2025\""),
            "{}",
            ran.manifest
        );
        assert_eq!(ran.written().2, Some(Retarget::Year(2026)));
    }

    #[test]
    fn the_oldest_installation_still_offers_another_when_chosen_by_flag() {
        let ran = Ran::init(
            "init-flag-oldest",
            vec![lv(2026, 64), lv(2025, 64), lv(2024, 64)],
            Some("2024"),
        );

        assert_eq!(ran.written().2, Some(Retarget::Year(2026)));
    }

    #[test]
    fn a_flag_year_that_is_not_installed_is_written_and_offers_nothing_with_one_installation() {
        let ran = Ran::init("init-flag-absent-one", vec![lv(2026, 64)], Some("2025"));

        assert_eq!(ran.written().0, Some(2025));
        assert!(
            ran.manifest.contains("labview = \">=2025\""),
            "{}",
            ran.manifest
        );
        assert_eq!(ran.written().2, None);
        assert!(
            !ran.events.contains(&Event::InitNoLabview),
            "no warning when the flag named one"
        );
    }

    #[test]
    fn a_flag_year_that_is_not_installed_offers_the_newest_of_several() {
        let ran = Ran::init(
            "init-flag-absent-two",
            vec![lv(2024, 64), lv(2026, 64)],
            Some("2025"),
        );

        assert_eq!(ran.written().0, Some(2025));
        assert_eq!(
            ran.written().1,
            vec!["2026 (64-bit)".to_string(), "2024 (64-bit)".to_string()]
        );
        assert_eq!(ran.written().2, Some(Retarget::Year(2026)));
    }

    #[test]
    fn one_installation_offers_nothing() {
        let ran = Ran::init("init-one", vec![lv(2026, 64)], None);

        assert_eq!(
            ran.written(),
            (Some(2026), vec!["2026 (64-bit)".into()], None)
        );
    }

    #[test]
    fn two_bitnesses_of_a_year_choose_the_64_bit_and_offer_the_other_by_path() {
        for targets in [
            vec![lv(2026, 32), lv(2026, 64)],
            vec![lv(2026, 64), lv(2026, 32)],
        ] {
            let ran = Ran::init("init-bitness", targets, None);

            assert_eq!(
                ran.written(),
                (
                    Some(2026),
                    vec!["2026 (64-bit)".into(), "2026 (32-bit)".into()],
                    Some(Retarget::Path(lv(2026, 32).path))
                )
            );
        }
    }

    #[test]
    fn a_bitness_offers_only_that_bitness_and_binds_the_venv_to_it() {
        let (scratch, root) = folder("init-bitness-flag", "App");
        let sink = Recorded::default();
        let mut env = env_on(&sink, &root);
        env.targets = vec![lv(2026, 64), lv(2026, 32)];
        env.flags.labview_bitness = Some(32);

        let done = run(&env, None, &git_ok).unwrap();

        let made = done.venv.unwrap();
        assert_eq!(
            (made.target.bitness, made.target.path),
            (32, lv(2026, 32).path)
        );

        // A bitness nothing has writes nothing at all.
        let (scratch_none, other) = folder("init-bitness-flag-none", "Other");
        let mut env = env_on(&sink, &other);
        env.targets = vec![lv(2026, 64)];
        env.flags.labview_bitness = Some(32);
        let why = run(&env, None, &no_git).err().unwrap().to_string();
        assert!(
            why.starts_with("no 32-bit LabVIEW installation detected"),
            "{why}"
        );
        assert!(!other.join("lvpm.toml").exists());

        let _ = std::fs::remove_dir_all(&scratch);
        let _ = std::fs::remove_dir_all(&scratch_none);
    }

    #[test]
    fn a_64_bit_older_year_does_not_outrank_a_newer_32_bit_one() {
        let ran = Ran::init("init-year-first", vec![lv(2025, 64), lv(2026, 32)], None);

        assert_eq!(ran.written().0, Some(2026));
        assert_eq!(ran.written().2, Some(Retarget::Year(2025)));
    }

    #[test]
    fn with_no_labview_the_manifest_has_none_and_init_warns_and_succeeds() {
        let ran = Ran::init("init-no-labview", Vec::new(), None);

        assert_eq!(
            ran.manifest,
            "[project]\nname = \"App\"\nversion = \"0.1.0\"\n\n[dependencies]\n"
        );
        assert_eq!(ran.done.labview, None);
        assert_eq!(ran.written(), (None, Vec::new(), None));
        assert_eq!(
            ran.events[1..],
            [
                Event::InitNoLabview,
                Event::InitGitignore {
                    path: ran.root().join(".gitignore"),
                    failed: None,
                },
                Event::InitGit {
                    outcome: GitOutcome::Initialized
                }
            ]
        );
    }

    #[test]
    fn with_no_labview_a_flag_still_names_the_year_and_nothing_warns() {
        let ran = Ran::init("init-no-labview-flag", Vec::new(), Some("2023"));

        assert!(
            ran.manifest.contains("labview = \">=2023\""),
            "{}",
            ran.manifest
        );
        assert!(
            !ran.events.contains(&Event::InitNoLabview),
            "{:?}",
            ran.events
        );
    }

    #[test]
    fn project_names_the_folder_and_is_taken_from_the_working_directory() {
        let (scratch, root) = folder("init-project", "Elsewhere");
        let mut env = env(&scratch);
        env.flags.project = Some(PathBuf::from("Elsewhere"));

        let done = run(&env, None, &git_ok).unwrap();

        assert_eq!(done.manifest, root.join("lvpm.toml"));
        assert!(!scratch.join("lvpm.toml").exists());
        assert!(
            std::fs::read_to_string(done.manifest)
                .unwrap()
                .contains("name = \"Elsewhere\"")
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_project_folder_that_is_not_there_is_refused_and_not_made() {
        let scratch = scratch_dir("init-missing");
        let mut env = env(&scratch);
        env.flags.project = Some(PathBuf::from("Missing"));

        let why = run(&env, None, &no_git).unwrap_err();

        assert!(
            matches!(&why, InitError::ProjectMissing { dir } if *dir == scratch.join("Missing")),
            "{why:?}"
        );
        assert!(!scratch.join("Missing").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_project_that_is_a_file_is_refused_like_a_missing_folder() {
        let (scratch, root) = folder("init-file", "Taken");
        std::fs::write(root.join("afile"), "x").unwrap();
        let mut env = env(&root);
        env.flags.project = Some(PathBuf::from("afile"));

        let why = run(&env, None, &no_git).unwrap_err();

        assert!(matches!(why, InitError::ProjectMissing { .. }), "{why:?}");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_write_that_fails_for_another_reason_says_what_it_was_writing() {
        let scratch = scratch_dir("init-write-fails");
        let path = scratch.join("no-such-dir").join("lvpm.toml");

        let why = write_new(&path, "x").unwrap_err();

        assert!(matches!(&why, InitError::Other(_)), "{why:?}");
        let InitError::Other(cause) = why else { return };
        assert!(
            format!("{cause:#}").starts_with(&format!("writing {}", path.display())),
            "{cause:#}"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn an_existing_manifest_is_refused_untouched_with_nothing_said() {
        let (scratch, root) = folder("init-exists", "Taken");
        std::fs::write(root.join("lvpm.toml"), "# mine\n").unwrap();
        let sink = Recorded::default();

        let why = run(&env_on(&sink, &root), None, &no_git).unwrap_err();

        assert!(
            matches!(&why, InitError::ManifestExists { path } if *path == root.join("lvpm.toml")),
            "{why:?}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("lvpm.toml")).unwrap(),
            "# mine\n"
        );
        assert!(sink.events().is_empty());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn write_new_refuses_an_existing_file_untouched() {
        let (scratch, root) = folder("init-race", "Raced");
        let path = root.join("lvpm.toml");
        std::fs::write(&path, "# mine\n").unwrap();

        let why = write_new(&path, "[project]\n").unwrap_err();

        assert!(matches!(why, InitError::ManifestExists { .. }), "{why:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# mine\n");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_manifest_in_a_parent_folder_does_not_block() {
        let (scratch, root) = folder("init-parent", "Parent");
        std::fs::write(root.join("lvpm.toml"), "# the parent's\n").unwrap();
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();

        let done = run(&env_on(&Recorded::default(), &app), None, &git_ok).unwrap();

        assert_eq!(done.manifest, app.join("lvpm.toml"));
        assert_eq!(
            std::fs::read_to_string(root.join("lvpm.toml")).unwrap(),
            "# the parent's\n"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_labview_version_that_is_not_a_year_writes_nothing() {
        for value in ["abc", "26.3", "99", ""] {
            let (scratch, root) = folder("init-bad-year", "App");
            let mut env = env(&root);
            env.flags.labview_version = Some(value.into());

            let why = run(&env, None, &no_git).unwrap_err();

            assert!(
                matches!(&why, InitError::BadLabview { value: v } if v == value),
                "{value:?}: {why:?}"
            );
            assert!(!root.join("lvpm.toml").exists(), "{value:?}");
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn a_manifest_or_a_missing_folder_is_reported_before_a_bad_flag() {
        let (scratch, root) = folder("init-order", "Taken");
        std::fs::write(root.join("lvpm.toml"), "").unwrap();
        let mut env = env(&root);
        env.flags.labview_version = Some("abc".into());
        assert!(matches!(
            run(&env, None, &no_git).unwrap_err(),
            InitError::ManifestExists { .. }
        ));

        env.flags.project = Some(PathBuf::from("Missing"));
        assert!(matches!(
            run(&env, None, &no_git).unwrap_err(),
            InitError::ProjectMissing { .. }
        ));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// `name` in `dir`: a `.vipc` for LabVIEW `target` listing `packages` as
    /// `(name-version, pinned, dependency)`.
    fn vipc_in(dir: &Path, name: &str, target: &str, packages: &[(&str, bool, bool)]) -> PathBuf {
        use std::io::Write;
        let listed: String = packages
            .iter()
            .map(|(full, pinned, dependency)| {
                format!(
                    "<Package><Name>{full}</Name><Included>false</Included>\
                     <Dependency>{dependency}</Dependency><Pinned>{pinned}</Pinned></Package>"
                )
            })
            .collect();
        let xml = format!(
            "<VI_Package_Configuration><Target><Name>LabVIEW</Name>\
             <Version>{target}</Version>{listed}</Target></VI_Package_Configuration>"
        );
        let path = dir.join(name);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file("config.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }

    /// `p.vipc` in `dir` listing `listed` as `(name-version, included)`, chosen
    /// and not pinned, and holding each of `archives` as `(entry, bytes)`.
    fn vipc_holding(dir: &Path, listed: &[(&str, bool)], archives: &[(&str, &[u8])]) -> PathBuf {
        use std::io::Write;
        let packages: String = listed
            .iter()
            .map(|(full, included)| {
                format!(
                    "<Package><Name>{full}</Name><Included>{included}</Included>\
                     <Dependency>false</Dependency><Pinned>false</Pinned></Package>"
                )
            })
            .collect();
        let xml = format!(
            "<VI_Package_Configuration><Target><Name>LabVIEW</Name>\
             <Version>13.0</Version>{packages}</Target></VI_Package_Configuration>"
        );
        let path = dir.join("p.vipc");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("config.xml", options).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        for (entry, bytes) in archives {
            zip.start_file(*entry, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    /// The bytes of a package archive `demo_lib-1.0.0.vip`.
    fn demo_lib_archive(scratch: &Path) -> Vec<u8> {
        let archive = super::super::testing::vip_in(scratch, "demo_lib", "1.0.0", "", &[], false);
        std::fs::read(archive).unwrap()
    }

    /// An environment in `root` whose cache is `scratch/cache`.
    fn env_caching<'a>(sink: &'a Recorded, scratch: &Path, root: &Path) -> OpEnv<'a> {
        let mut env = env_on(sink, root);
        env.config.cache = scratch.join("cache");
        env
    }

    #[test]
    fn an_embedded_archive_is_extracted_after_the_manifest_and_before_git_and_not_cached() {
        let (scratch, root) = folder("init-embed-extract", "App");
        let archive = demo_lib_archive(&scratch);
        vipc_holding(
            &root,
            &[("demo_lib-1.0.0", true)],
            &[("Packages/demo_lib-1.0.0.vip", &archive)],
        );
        let sink = Recorded::default();
        let env = env_caching(&sink, &scratch, &root);

        let done = run(&env, Some(Path::new("p.vipc")), &git_ok).unwrap();

        let text = std::fs::read_to_string(done.manifest).unwrap();
        assert!(text.contains("demo_lib = \">=1.0.0\""), "{text}");
        // The .vipc is in the project's own folder, so the archives go to packages/.
        assert!(
            text.contains("packages = { path = \"packages\" }"),
            "{text}"
        );
        assert_eq!(
            std::fs::read(root.join("packages/demo_lib-1.0.0.vip")).unwrap(),
            archive
        );
        let events = sink.events();
        assert!(matches!(events[0], Event::InitManifestWritten { .. }));
        assert!(matches!(events[1], Event::InitDependenciesAdded { .. }));
        assert_eq!(
            events[2],
            Event::InitArchivesExtracted {
                from: "p.vipc".into(),
                source: "packages".into(),
                folder: "packages".into(),
                files: vec!["packages/demo_lib-1.0.0.vip".into()],
            }
        );
        assert_eq!(events.len(), 5, "{events:?}");
        assert!(matches!(events[3], Event::InitGitignore { .. }));
        assert!(matches!(events[4], Event::InitGit { .. }));
        assert!(!scratch.join("cache").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_folder_is_the_vipcs_own_when_inside_the_project_else_packages_and_extract_to_wins() {
        let cases = [
            ("own", "deps/p.vipc", None, Some("deps")),
            ("deeper", "a/b/p.vipc", None, Some("a/b")),
            ("beside-the-manifest", "p.vipc", None, Some("packages")),
            ("chosen", "deps/p.vipc", Some("vendor"), Some("vendor")),
            ("outside", "../p.vipc", Some("../out"), None),
        ];
        for (tag, vipc, extract_to, expected) in cases {
            let (scratch, root) = folder(&format!("init-extract-folder-{tag}"), "App");
            let archive = demo_lib_archive(&scratch);
            let vipc_path = root.join(vipc);
            std::fs::create_dir_all(vipc_path.parent().unwrap()).unwrap();
            vipc_holding(
                vipc_path.parent().unwrap(),
                &[("demo_lib-1.0.0", true)],
                &[("demo_lib-1.0.0.vip", &archive)],
            );
            let sink = Recorded::default();
            let env = env_caching(&sink, &scratch, &root);

            let done = import(
                &env,
                Path::new(vipc),
                false,
                None,
                extract_to.map(Path::new),
                false,
            );

            match expected {
                Some(folder) => {
                    let done = done.unwrap();
                    assert_eq!(
                        done.extracted,
                        [format!("{folder}/demo_lib-1.0.0.vip")],
                        "{tag}"
                    );
                    assert!(
                        root.join(folder).join("demo_lib-1.0.0.vip").is_file(),
                        "{tag}"
                    );
                }
                None => assert!(
                    matches!(done, Err(InitError::ExtractOutside { .. })),
                    "{tag}: {done:?}"
                ),
            }
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn an_entry_path_with_backslashes_does_not_choose_where_the_archive_goes() {
        let (scratch, root) = folder("init-extract-backslash", "App");
        let archive = demo_lib_archive(&scratch);
        vipc_holding(
            &root,
            &[("demo_lib-1.0.0", true)],
            &[(r"a\..\..\demo_lib-1.0.0.vip", &archive)],
        );
        let sink = Recorded::default();
        let env = env_caching(&sink, &scratch, &root);

        let done = import(&env, Path::new("p.vipc"), false, None, None, false).unwrap();

        assert_eq!(done.extracted, ["packages/demo_lib-1.0.0.vip"]);
        assert!(root.join("packages/demo_lib-1.0.0.vip").is_file());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_a_link_out_of_the_project_is_refused_before_anything_is_written() {
        let (scratch, root) = folder("init-extract-link", "App");
        let archive = demo_lib_archive(&scratch);
        vipc_holding(
            &root,
            &[("demo_lib-1.0.0", true)],
            &[("demo_lib-1.0.0.vip", &archive)],
        );
        let outside = scratch.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("packages")).unwrap();
        let sink = Recorded::default();
        let env = env_caching(&sink, &scratch, &root);

        let why = run(&env, Some(Path::new("p.vipc")), &no_git).unwrap_err();

        assert!(matches!(why, InitError::ExtractOutside { .. }), "{why:?}");
        assert_nothing_written(&root);
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_file_of_the_same_name_with_other_bytes_stops_the_import_before_anything_is_written() {
        let (scratch, root) = folder("init-extract-conflict", "App");
        let archive = demo_lib_archive(&scratch);
        vipc_holding(
            &root,
            &[("demo_lib-1.0.0", true)],
            &[("demo_lib-1.0.0.vip", &archive)],
        );
        std::fs::create_dir(root.join("packages")).unwrap();
        std::fs::write(root.join("packages/demo_lib-1.0.0.vip"), b"other").unwrap();
        let sink = Recorded::default();
        let env = env_caching(&sink, &scratch, &root);

        let why = run(&env, Some(Path::new("p.vipc")), &no_git).unwrap_err();

        assert!(
            matches!(&why, InitError::ExtractConflict { file } if file == "packages/demo_lib-1.0.0.vip"),
            "{why:?}"
        );
        assert_nothing_written(&root);
        assert_eq!(
            std::fs::read(root.join("packages/demo_lib-1.0.0.vip")).unwrap(),
            b"other"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_folder_that_cannot_be_made_fails_the_run_before_the_manifest_is_written() {
        let (scratch, root) = folder("init-extract-io-fails", "App");
        let archive = demo_lib_archive(&scratch);
        vipc_holding(
            &root,
            &[("demo_lib-1.0.0", true)],
            &[("demo_lib-1.0.0.vip", &archive)],
        );
        std::fs::write(root.join("packages"), "a file where the folder goes").unwrap();
        let sink = Recorded::default();
        let env = env_caching(&sink, &scratch, &root);

        let why = run(&env, Some(Path::new("p.vipc")), &no_git).unwrap_err();

        assert!(matches!(why, InitError::Other(_)), "{why:?}");
        assert_nothing_written(&root);
        let _ = std::fs::remove_dir_all(&scratch);
    }
    #[test]
    fn an_included_package_with_no_archive_inside_is_a_warning_and_still_a_dependency() {
        let (scratch, root) = folder("init-embed-missing", "App");
        vipc_holding(&root, &[("demo_lib-1.0.0", true)], &[]);
        let sink = Recorded::default();
        let env = env_caching(&sink, &scratch, &root);

        let done = run(&env, Some(Path::new("p.vipc")), &git_ok).unwrap();

        assert!(
            std::fs::read_to_string(done.manifest)
                .unwrap()
                .contains("demo_lib = \">=1.0.0\"")
        );
        assert!(sink.events().contains(&Event::InitPackageNotEmbedded {
            name: "demo_lib".into(),
            version: "1.0.0".into(),
            from: "p.vipc".into(),
        }));
        assert!(!scratch.join("cache").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn an_archive_that_cannot_be_taken_is_refused_and_nothing_is_written() {
        // Entries holding a real archive or junk, and what the refusal says.
        let cases = [
            (
                "not-a-package",
                vec!["demo_lib-1.0.0.vip"],
                false,
                "p.vipc: embedded demo_lib-1.0.0.vip is not a package: ",
            ),
            (
                "twice",
                vec!["a/demo_lib-1.0.0.vip", "b/demo_lib-1.0.0.vip"],
                true,
                "p.vipc: more than one demo_lib-1.0.0.vip inside",
            ),
        ];
        for (tag, entries, is_package, message) in cases {
            let (scratch, root) = folder(&format!("init-embed-refused-{tag}"), "App");
            let bytes = match is_package {
                true => demo_lib_archive(&scratch),
                false => b"junk".to_vec(),
            };
            let archives: Vec<(&str, &[u8])> = entries.iter().map(|e| (*e, &bytes[..])).collect();
            vipc_holding(&root, &[("demo_lib-1.0.0", true)], &archives);
            let sink = Recorded::default();
            let env = env_caching(&sink, &scratch, &root);

            let why = run(&env, Some(Path::new("p.vipc")), &no_git).unwrap_err();

            let InitError::BadSource { why } = why else {
                panic!("{tag}: {why:?}")
            };
            assert!(why.starts_with(message), "{tag}: {why}");
            assert!(sink.events().is_empty(), "{tag}");
            assert_nothing_written(&root);
            assert!(!scratch.join("cache").exists(), "{tag}");
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    /// A refusal leaves none of what `init` makes.
    fn assert_nothing_written(root: &Path) {
        for name in ["lvpm.toml", ".git", ".lv-venv"] {
            assert!(!root.join(name).exists(), "{name} was made");
        }
    }

    #[test]
    fn from_adds_the_chosen_packages_exact_or_floored_and_reports_them_and_the_skips() {
        let (scratch, root) = folder("init-from-adds", "App");
        vipc_in(
            &root,
            "p.vipc",
            "13.0",
            &[
                ("pinned_lib-1.0.0.1", true, false),
                ("floating_lib-2.0.0.2", false, false),
                ("needed_lib-3.0.0.3", false, true),
            ],
        );
        let sink = Recorded::default();
        let mut env = env_on(&sink, &root);
        env.flags.labview_version = Some("2023".into());

        let done = run(&env, Some(Path::new("p.vipc")), &git_ok).unwrap();

        assert_eq!(
            std::fs::read_to_string(&done.manifest).unwrap(),
            "[project]\nname = \"App\"\nversion = \"0.1.0\"\nlabview = \">=2023\"\n\n\
             [dependencies]\npinned_lib = \"1.0.0.1\"\nfloating_lib = \">=2.0.0.2\"\n"
        );
        assert_eq!(
            sink.events(),
            [
                Event::InitManifestWritten {
                    path: done.manifest.clone(),
                    labview: Some(2023),
                    installed: vec!["2026 (64-bit)".into()],
                    retarget: None,
                    source_labview: Some(2013),
                    source_kind: Some(SourceKind::Vipc),
                },
                Event::InitDependenciesAdded {
                    from: "p.vipc".into(),
                    added: vec![
                        AddedDependency {
                            name: "pinned_lib".into(),
                            constraint: "1.0.0.1".into()
                        },
                        AddedDependency {
                            name: "floating_lib".into(),
                            constraint: ">=2.0.0.2".into()
                        },
                    ],
                    skipped: 1,
                },
                Event::InitGitignore {
                    path: root.join(".gitignore"),
                    failed: None,
                },
                Event::InitGit {
                    outcome: GitOutcome::Initialized
                }
            ]
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_gitignore_that_is_there_is_left_alone_and_unsaid() {
        let (scratch, root) = folder("init-gitignore-kept", "App");
        std::fs::write(root.join(".gitignore"), "mine\n").unwrap();
        let sink = Recorded::default();
        run(&env_on(&sink, &root), None, &git_ok).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "mine\n"
        );
        let said = sink.events();
        assert!(
            !said
                .iter()
                .any(|e| matches!(e, Event::InitGitignore { .. })),
            "{said:?}"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_gitignore_lists_a_venv_inside_the_project_only() {
        let venv_line = |dir: &str| {
            gitignore_text(Path::new(dir))
                .strip_prefix(LABVIEW_GITIGNORE)
                .unwrap()
                .to_string()
        };
        assert_eq!(venv_line(".lv-venv"), "\n# lvpm's venv\n/.lv-venv/\n");
        assert_eq!(venv_line("./sub/.venv"), "\n# lvpm's venv\n/sub/.venv/\n");
        assert_eq!(venv_line("/venvs"), "");
        assert_eq!(venv_line("../venvs"), "");
        assert_eq!(venv_line(""), "");
        #[cfg(windows)]
        {
            assert_eq!(venv_line(r"sub\.venv"), "\n# lvpm's venv\n/sub/.venv/\n");
            assert_eq!(venv_line(r"\venvs"), "");
            assert_eq!(venv_line(r"C:\venvs"), "");
        }
    }

    #[test]
    fn a_vipc_with_no_packages_adds_none_and_says_so() {
        let (scratch, root) = folder("init-from-empty", "App");
        vipc_in(&root, "p.vipc", "13.0", &[]);
        let sink = Recorded::default();

        let done = run(&env_on(&sink, &root), Some(Path::new("p.vipc")), &git_ok).unwrap();

        assert!(
            std::fs::read_to_string(done.manifest)
                .unwrap()
                .ends_with("[dependencies]\n")
        );
        assert!(sink.events().contains(&Event::InitDependenciesAdded {
            from: "p.vipc".into(),
            added: Vec::new(),
            skipped: 0
        }));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn from_is_taken_from_the_working_directory_not_from_project() {
        let (scratch, work) = folder("init-from-cwd", "Work");
        let app = work.join("App");
        std::fs::create_dir(&app).unwrap();
        vipc_in(
            &work,
            "p.vipc",
            "13.0",
            &[("demo_lib-1.0.0.1", false, false)],
        );
        let mut env = env(&work);
        env.flags.project = Some(PathBuf::from("App"));

        let done = run(&env, Some(Path::new("p.vipc")), &git_ok).unwrap();

        assert_eq!(done.manifest, app.join("lvpm.toml"));
        assert!(
            std::fs::read_to_string(done.manifest)
                .unwrap()
                .contains("demo_lib = \">=1.0.0.1\"")
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_labview_of_the_from_file_is_reported_and_never_chosen() {
        // The .vipc targets 2013, which is neither installed nor named by a flag.
        let ran = |tag, targets, flag| {
            let (scratch, root) = folder(tag, "App");
            vipc_in(&root, "p.vipc", "13.0", &[]);
            let sink = Recorded::default();
            let mut env = env_on(&sink, &root);
            env.targets = targets;
            env.flags.labview_version = flag;
            let done = run(&env, Some(Path::new("p.vipc")), &git_ok).unwrap();
            let manifest = std::fs::read_to_string(done.manifest).unwrap();
            let _ = std::fs::remove_dir_all(&scratch);
            (done.labview, manifest, sink.events())
        };

        let (labview, _, events) = ran("init-from-lv-installed", vec![lv(2026, 64)], None);
        assert_eq!(labview, Some(2026));
        assert!(matches!(
            events[0],
            Event::InitManifestWritten {
                labview: Some(2026),
                source_labview: Some(2013),
                ..
            }
        ));

        let (labview, manifest, events) = ran("init-from-lv-none", Vec::new(), None);
        assert_eq!(labview, None);
        assert!(!manifest.contains("labview"), "{manifest}");
        assert!(events.contains(&Event::InitNoLabview));
        assert!(matches!(
            events[0],
            Event::InitManifestWritten {
                labview: None,
                source_labview: Some(2013),
                ..
            }
        ));

        let (labview, _, _) = ran("init-from-lv-flag", Vec::new(), Some("2023".into()));
        assert_eq!(labview, Some(2023));
    }

    #[test]
    fn a_dragon_file_is_refused_by_its_name_alone_and_nothing_is_written() {
        for typed in ["p.dragon", "P.DRAGON", "sub/Project.Dragon", ".dragon"] {
            let (scratch, root) = folder("init-dragon", "App");
            let sink = Recorded::default();

            let why = run(&env_on(&sink, &root), Some(Path::new(typed)), &no_git).unwrap_err();

            assert!(
                matches!(&why, InitError::DragonFile { file } if file == typed),
                "{typed}: {why:?}"
            );
            assert!(sink.events().is_empty(), "{typed}");
            assert_nothing_written(&root);
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn a_bad_from_file_is_refused_naming_it_as_typed_and_nothing_is_written() {
        let (scratch, root) = folder("init-from-bad", "App");
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("bad.vipc"), "hello").unwrap();
        let typed = Path::new("sub").join("bad.vipc");
        let missing = Path::new("sub").join("missing.vipc");
        let sink = Recorded::default();

        for (from, what) in [(&typed, "not a zip file"), (&missing, "cannot be read: ")] {
            let why = run(&env_on(&sink, &root), Some(from), &no_git).unwrap_err();

            let InitError::BadSource { why } = why else {
                panic!("{from:?}: {why:?}")
            };
            assert!(
                why.starts_with(&format!("{}: {what}", from.display())),
                "{why}"
            );
        }
        assert!(sink.events().is_empty());
        assert_nothing_written(&root);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// A `vipm.toml` with every table the converter knows, one it does not use.
    const VIPM_TOML: &str = r#"[project]
name = "daq-tool"
version = "0.1.0"
labview-version = "2021"

[dependencies]
labview_open_source_lib_serializer = "1.2.1.16"

[dev-dependencies]
jki_vi_tester = "3.0.0.1"

[nipm.dependencies]
ni-daqmx-labview-support = "26.0"

[tool.vipm]
build = "x"
"#;

    /// `vipm.toml` holding `text` in a folder `name`, and `init --from` it run there.
    fn init_from_vipm_toml(
        tag: &str,
        name: &str,
        text: &str,
    ) -> (Result<Initialized, InitError>, Vec<Event>, PathBuf) {
        let (scratch, root) = folder(tag, name);
        std::fs::write(root.join("vipm.toml"), text).unwrap();
        let sink = Recorded::default();
        let mut env = env_on(&sink, &root);
        env.flags.labview_version = Some("2023".into());
        let done = run(&env, Some(Path::new("vipm.toml")), &git_ok);
        (done, sink.events(), scratch)
    }

    #[test]
    fn a_vipm_toml_becomes_the_lvpm_toml_with_its_project_packages_and_nipm_table() {
        let (done, events, scratch) = init_from_vipm_toml("init-vipm-toml", "App", VIPM_TOML);

        let done = done.unwrap();

        assert_eq!(
            std::fs::read_to_string(&done.manifest).unwrap(),
            "[project]\nname = \"daq-tool\"\nversion = \"0.1.0\"\nlabview = \">=2023\"\n\n\
             [dependencies]\nlabview_open_source_lib_serializer = \"1.2.1.16\"\n\n\
             [dev-dependencies]\njki_vi_tester = \"3.0.0.1\"\n\n\
             [nipm.dependencies]\nni-daqmx-labview-support = \"26.0\"\n"
        );
        assert_eq!(
            events[..3],
            [
                Event::InitManifestWritten {
                    path: done.manifest.clone(),
                    labview: Some(2023),
                    installed: vec!["2026 (64-bit)".into()],
                    retarget: None,
                    source_labview: Some(2021),
                    source_kind: Some(SourceKind::VipmToml),
                },
                Event::InitDependenciesAdded {
                    from: "vipm.toml".into(),
                    added: vec![AddedDependency {
                        name: "labview_open_source_lib_serializer".into(),
                        constraint: "1.2.1.16".into()
                    }],
                    skipped: 0,
                },
                Event::VipmManifestConverted {
                    path: PathBuf::from("vipm.toml"),
                    unused: vec!["tool".into()],
                    labview: None,
                    dev_dependencies: 1,
                },
            ]
        );
        assert_eq!(
            std::fs::read_to_string(done.manifest.with_file_name("vipm.toml")).unwrap(),
            VIPM_TOML
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_vipm_toml_with_only_dependencies_is_named_after_the_folder_with_no_nipm_table() {
        let (done, events, scratch) = init_from_vipm_toml(
            "init-vipm-toml-deps",
            "tool",
            "[dependencies]\na_lib = \"1.0.0.1\"\n",
        );

        let manifest = std::fs::read_to_string(done.unwrap().manifest).unwrap();

        assert_eq!(
            manifest,
            "[project]\nname = \"tool\"\nversion = \"0.1.0\"\nlabview = \">=2023\"\n\n\
             [dependencies]\na_lib = \"1.0.0.1\"\n"
        );
        assert!(matches!(
            events[0],
            Event::InitManifestWritten {
                source_labview: None,
                ..
            }
        ));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_nipm_table_is_copied_as_written_and_never_named_as_not_used() {
        let nipm = "[nipm.dependencies]\nni-daqmx = { version = \"24.5.0\", feed = \"ni-daq\" }\n\
                    ni-visa = '24.0'\n";
        let (done, events, scratch) = init_from_vipm_toml(
            "init-vipm-toml-nipm",
            "App",
            &format!("[nipm.feeds]\nni-daq = \"https://x\"\n\n{nipm}"),
        );

        let manifest = std::fs::read_to_string(done.unwrap().manifest).unwrap();

        assert!(manifest.ends_with(&format!("\n{nipm}")), "{manifest}");
        let unused = events.iter().find_map(|event| match event {
            Event::VipmManifestConverted { unused, .. } => Some(unused.clone()),
            _ => None,
        });
        assert_eq!(unused, Some(vec!["nipm.feeds".to_string()]));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_vipm_toml_the_converter_refuses_writes_nothing_and_says_why_after_its_name() {
        let cases = [
            ("[project", "vipm.toml: "),
            (
                "[dependencies]\na = \">=1.0\"\n",
                "vipm.toml: [dependencies] \">=1.0\": vipm.toml requires an exact version",
            ),
        ];
        for (text, message) in cases {
            let (done, events, scratch) = init_from_vipm_toml("init-vipm-toml-bad", "App", text);

            let InitError::BadSource { why } = done.unwrap_err() else {
                panic!("{text:?}: not a bad source")
            };

            assert!(why.starts_with(message), "{text:?}: {why}");
            assert!(!why.ends_with('\n'), "{text:?}: {why:?}");
            assert!(events.is_empty(), "{text:?}");
            assert_nothing_written(&scratch.join("App"));
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn a_vipm_toml_labview_version_that_is_no_year_is_not_reported() {
        let (done, events, scratch) = init_from_vipm_toml(
            "init-vipm-toml-latest",
            "App",
            "[project]\nlabview-version = \"latest\"\n",
        );

        assert!(done.is_ok());
        assert!(events.iter().any(|e| matches!(
            e,
            Event::InitManifestWritten {
                source_labview: None,
                ..
            }
        )));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_vipm_toml_that_is_not_there_is_refused_as_cannot_be_read() {
        let (scratch, root) = folder("init-vipm-toml-missing", "App");

        let why = run(&env(&root), Some(Path::new("vipm.toml")), &no_git).unwrap_err();

        assert!(
            matches!(&why, InitError::BadSource { why } if why.starts_with("vipm.toml: cannot be read: ")),
            "{why:?}"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn the_from_file_is_read_last_after_project_manifest_and_flag_are_checked() {
        let (scratch, root) = folder("init-from-order", "App");
        let from = Some(Path::new("p.dragon"));
        std::fs::write(root.join("lvpm.toml"), "").unwrap();
        let mut env = env(&root);
        env.flags.labview_version = Some("abc".into());
        env.flags.project = Some(PathBuf::from("Missing"));
        assert!(matches!(
            run(&env, from, &no_git).unwrap_err(),
            InitError::ProjectMissing { .. }
        ));

        env.flags.project = None;
        assert!(matches!(
            run(&env, from, &no_git).unwrap_err(),
            InitError::ManifestExists { .. }
        ));

        std::fs::remove_file(root.join("lvpm.toml")).unwrap();
        assert!(matches!(
            run(&env, from, &no_git).unwrap_err(),
            InitError::BadLabview { .. }
        ));

        env.flags.labview_version = None;
        assert!(matches!(
            run(&env, from, &no_git).unwrap_err(),
            InitError::DragonFile { .. }
        ));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn import_adds_a_vipc_into_the_existing_manifest_and_keeps_the_rest() {
        let (scratch, root) = folder("import-existing", "App");
        let manifest = root.join("lvpm.toml");
        std::fs::write(
            &manifest,
            "[project]\nname = \"App\" # mine\n\n[dependencies]\nalpha = \"1.0\"\n\n[dependency-groups.test]\nbeta = \">=0.1\"\n",
        )
        .unwrap();
        vipc_in(
            &root,
            "p.vipc",
            "23.0",
            &[
                ("alpha-2.0", true, false),
                ("beta-0.2", true, false),
                ("dep_only-1.0", false, true),
            ],
        );
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        let done = import(&env, Path::new("p.vipc"), false, None, None, false).unwrap();

        assert!(!done.created);
        assert_eq!(done.skipped, 1);
        let text = std::fs::read_to_string(&manifest).unwrap();
        assert!(text.contains("name = \"App\" # mine"), "{text}");
        assert!(text.contains("alpha = \"2.0\""), "{text}");
        // beta stays in the group that declared it.
        assert!(
            text.contains("[dependency-groups.test]\nbeta = \"0.2\""),
            "{text}"
        );
        assert!(!text.contains("dep_only"), "{text}");
        assert_eq!(done.saved[0].was.as_deref(), Some("1.0"));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn import_rewrites_a_key_written_in_another_case_instead_of_adding_one() {
        let (scratch, root) = folder("import-case", "App");
        let manifest = root.join("lvpm.toml");
        std::fs::write(
            &manifest,
            "[project]
name = \"App\"

[dependencies]
Alpha = \"1.0\"
",
        )
        .unwrap();
        vipc_in(&root, "p.vipc", "23.0", &[("alpha-2.0", true, false)]);
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        let done = import(&env, Path::new("p.vipc"), false, None, None, false).unwrap();

        let text = std::fs::read_to_string(&manifest).unwrap();
        assert!(text.contains("Alpha = \"2.0\""), "{text}");
        assert!(!text.contains("alpha ="), "{text}");
        assert_eq!(done.saved[0].name, "Alpha");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn import_all_takes_dependency_packages_into_the_named_group_and_dry_run_writes_nothing() {
        let (scratch, root) = folder("import-all", "App");
        vipc_in(
            &root,
            "p.vipc",
            "23.0",
            &[("alpha-2.0", true, false), ("dep_only-1.0", false, true)],
        );
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        let dry = import(&env, Path::new("p.vipc"), true, Some("tools"), None, true).unwrap();
        assert!(dry.created && !root.join("lvpm.toml").exists());

        let done = import(&env, Path::new("p.vipc"), true, Some("tools"), None, false).unwrap();
        let text = std::fs::read_to_string(&done.manifest).unwrap();
        assert!(text.starts_with("[project]\nname = \"App\""), "{text}");
        assert!(
            text.contains("[dependency-groups.tools]\nalpha = \"2.0\"\ndep_only = \">=1.0\""),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn import_into_a_group_written_the_old_way_is_refused_and_writes_nothing() {
        let (scratch, root) = folder("import-old-group", "App");
        vipc_in(&root, "p.vipc", "23.0", &[("alpha-2.0", true, false)]);
        let manifest = root.join("lvpm.toml");
        let before = "[project]\nname = \"App\"\n\n[dependencies.tools]\nbeta = \"*\"\n";
        std::fs::write(&manifest, before).unwrap();
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        let error =
            import(&env, Path::new("p.vipc"), false, Some("tools"), None, false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "[dependencies.tools] is the lvpm 0.3 form of a group; \
             rename the header to [dependency-groups.tools], then run this again"
        );
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn import_of_a_package_named_like_an_old_form_group_is_refused_and_writes_nothing() {
        for package in ["tools", "Tools"] {
            let (scratch, root) = folder("import-old-group-name", "App");
            let vipc_package = format!("{package}-1.0");
            vipc_in(&root, "p.vipc", "23.0", &[(&vipc_package, true, false)]);
            let manifest = root.join("lvpm.toml");
            let before = "[project]\nname = \"App\"\n\n[dependencies.tools]\nbeta = \"*\"\n";
            std::fs::write(&manifest, before).unwrap();
            let sink = Recorded::default();
            let env = env_on(&sink, &root);

            let error = import(&env, Path::new("p.vipc"), false, None, None, false).unwrap_err();
            assert_eq!(
                error.to_string(),
                "[dependencies.tools] is the lvpm 0.3 form of a group; \
                 rename the header to [dependency-groups.tools], then run this again"
            );
            assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before);
            let _ = std::fs::remove_dir_all(&scratch);
        }
    }

    #[test]
    fn import_beside_a_group_written_the_old_way_warns_and_leaves_the_group() {
        let (scratch, root) = folder("import-old-group-warns", "App");
        vipc_in(&root, "p.vipc", "23.0", &[("alpha-2.0", true, false)]);
        let manifest = root.join("lvpm.toml");
        let before = "[project]\nname = \"App\"\n\n[dependencies.tools]\nbeta = \"*\"\n";
        std::fs::write(&manifest, before).unwrap();
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        import(&env, Path::new("p.vipc"), false, None, None, false).unwrap();
        let after = project::read(&manifest).unwrap();
        let names: Vec<_> = after.dependencies.iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["alpha"]);
        let beta = ("beta".to_string(), project::Constraint::Any);
        assert_eq!(after.groups, vec![("tools".to_string(), vec![beta])]);
        let warned: Vec<_> = (sink.events().into_iter())
            .filter_map(|e| match e {
                Event::OldFormGroup { group, .. } => Some(group),
                _ => None,
            })
            .collect();
        assert_eq!(warned, vec!["tools".to_string()]);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn import_refuses_all_for_a_vipm_toml_and_an_empty_group() {
        let (scratch, root) = folder("import-refused", "App");
        let sink = Recorded::default();
        let env = env_on(&sink, &root);
        for (file, all, group) in [("vipm.toml", true, None), ("p.vipc", false, Some(" "))] {
            assert!(matches!(
                import(&env, Path::new(file), all, group, None, false).unwrap_err(),
                InitError::BadSource { .. }
            ));
        }
        assert!(!root.join("lvpm.toml").exists());
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn edits_stay_in_memory_until_written_and_a_new_manifest_starts_from_text() {
        let (scratch, root) = folder("import-in-memory", "App");
        // alpha is saved before tools is refused: the file has neither.
        vipc_in(
            &root,
            "p.vipc",
            "23.0",
            &[("alpha-2.0", true, false), ("tools-1.0", true, false)],
        );
        let manifest = root.join("lvpm.toml");
        let before = "[project]\nname = \"App\"\n\n[dependencies.tools]\nbeta = \"*\"\n";
        std::fs::write(&manifest, before).unwrap();
        let sink = Recorded::default();
        let env = env_on(&sink, &root);
        let err = format!(
            "{:#}",
            import(&env, Path::new("p.vipc"), false, None, None, false).unwrap_err()
        );
        assert!(err.contains("lvpm 0.3 form of a group"), "{err}");
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before);

        // A manifest that does not exist yet is created by the write, not before.
        std::fs::remove_file(&manifest).unwrap();
        vipc_in(&root, "p.vipc", "23.0", &[("alpha-2.0", true, false)]);
        let dry = import(&env, Path::new("p.vipc"), false, None, None, true).unwrap();
        assert!(dry.created && !manifest.exists());
        import(&env, Path::new("p.vipc"), false, None, None, false).unwrap();
        let after = project::read(&manifest).unwrap();
        assert_eq!(after.name.as_deref(), Some("App"));
        assert_eq!(after.dependencies.len(), 1);
        // Upstream also sets [project] labview through the edit; gone: import keeps [project] as written (#132).
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_default_group_gives_way_to_the_group_already_declaring_the_package() {
        let (scratch, root) = folder("import-declaring-group", "App");
        let manifest = root.join("lvpm.toml");
        std::fs::write(
            &manifest,
            "[project]\nname = \"App\"\n\n[dependencies]\n\n[dependency-groups.test]\ncaraya = \"1.0\"\n",
        )
        .unwrap();
        vipc_in(
            &root,
            "p.vipc",
            "23.0",
            &[("Caraya-1.4.5.165", true, false), ("lint-2.0", true, false)],
        );
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        // Declared in `test`: updated there, not duplicated into the default table.
        let done = import(&env, Path::new("p.vipc"), false, None, None, false).unwrap();
        let saved: Vec<_> = (done.saved.iter())
            .map(|e| (e.table.as_str(), e.name.as_str(), e.was.as_deref()))
            .collect();
        assert_eq!(
            saved,
            [
                ("dependency-groups.test", "caraya", Some("1.0")),
                ("dependencies", "lint", None)
            ]
        );
        // An explicit group wins over both.
        let done = import(&env, Path::new("p.vipc"), false, Some("ci"), None, false).unwrap();
        assert!(
            (done.saved.iter()).all(|e| e.table == "dependency-groups.ci"),
            "{:?}",
            done.saved
        );
        let p = project::read(&manifest).unwrap();
        let group = |name: &str| {
            (p.groups.iter())
                .find(|(n, _)| n == name)
                .map(|(_, g)| g.len())
        };
        assert_eq!(
            (p.dependencies.len(), group("test"), group("ci")),
            (1, Some(1), Some(2))
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn nipm_entries_are_copied_as_written() {
        let (scratch, root) = folder("import-nipm", "App");
        let manifest = root.join("lvpm.toml");
        std::fs::write(&manifest, "[project]\nname = \"x\"\n").unwrap();
        let nipm = "ni-visa = '24.0'\nni-daqmx = { version = \"24.5.0\", feed = \"ni-daq\" }\n";
        let vipm = root.join("vipm.toml");
        std::fs::write(&vipm, format!("[nipm.dependencies]\n{nipm}")).unwrap();
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        let done = import(&env, Path::new("vipm.toml"), false, None, None, false).unwrap();
        assert_eq!(done.nipm_added, 2);
        let after = std::fs::read_to_string(&manifest).unwrap();
        assert!(
            after.ends_with(&format!("[nipm.dependencies]\n{nipm}")),
            "{after}"
        );
        assert!(
            !after.contains("[nipm]\n"),
            "no empty [nipm] header: {after}"
        );
        assert_eq!(
            project::read(&manifest).unwrap().nipm,
            ["ni-visa", "ni-daqmx"]
        );

        // One already there is kept, whatever the file says for it.
        std::fs::write(&vipm, "[nipm.dependencies]\nni-visa = '25.0'\n").unwrap();
        let done = import(&env, Path::new("vipm.toml"), false, None, None, false).unwrap();
        assert_eq!(done.nipm_added, 0);
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), after);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn a_nipm_entry_differing_only_in_case_is_already_there() {
        // Upstream's nipm_entries_are_copied_as_written, last assert.
        let (scratch, root) = folder("import-nipm-case", "App");
        let manifest = root.join("lvpm.toml");
        let before = "[project]\nname = \"x\"\n\n[nipm.dependencies]\nni-visa = '24.0'\n";
        std::fs::write(&manifest, before).unwrap();
        std::fs::write(
            root.join("vipm.toml"),
            "[nipm.dependencies]\nNI-VISA = '25.0'\n",
        )
        .unwrap();
        let sink = Recorded::default();
        let env = env_on(&sink, &root);
        let done = import(&env, Path::new("vipm.toml"), false, None, None, false).unwrap();
        let after = std::fs::read_to_string(&manifest).unwrap();
        let _ = std::fs::remove_dir_all(&scratch);
        assert_eq!(done.nipm_added, 0);
        assert_eq!(after, before);
    }

    #[test]
    fn an_import_that_fails_part_way_leaves_the_manifest_as_it_was() {
        let (scratch, root) = folder("import-part-way", "App");
        let manifest = root.join("lvpm.toml");
        let before = "[project]\nname = \"App\"\n\n[dependencies.tools]\nbeta = \"*\"\n";
        std::fs::write(&manifest, before).unwrap();
        std::fs::write(
            root.join("vipm.toml"),
            "[dependencies]\na = \"1.0\"\nb = \"2.0\"\ntools = \"1.0\"\n",
        )
        .unwrap();
        let sink = Recorded::default();
        let env = env_on(&sink, &root);

        let error = import(&env, Path::new("vipm.toml"), false, None, None, false).unwrap_err();
        assert!(
            error.to_string().contains("lvpm 0.3 form of a group"),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before);
        // Upstream also fails an import with no manifest and finds no skeleton; gone: a new skeleton has no old-form group to refuse.
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
