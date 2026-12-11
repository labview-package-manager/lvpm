//! Edits to one entry of `lvpm.toml`, leaving every other byte as it was.
//!
//! The manifest is user-owned (comments, ordering, blank lines), so an edit
//! goes through `toml_edit`, which keeps the formatting of what it does not
//! touch. [`set`] and [`remove`] are pure: text in, text out. [`set_file`] and
//! [`remove_file`] apply one to a file, and write only when the text changed.

use anyhow::{Context, Result};
use std::path::Path;
use toml_edit::{DocumentMut, InlineTable, Item, Table, Value};

/// Which dependency table an edit targets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum DependencyTable {
    Dependencies,
    /// `[dependencies.<name>]`.
    Group(String),
}

impl DependencyTable {
    /// The table's name in the manifest, as it appears between brackets.
    pub fn key(&self) -> String {
        self.path().join(".")
    }

    /// The keys that lead from the top of the manifest to the table.
    fn path(&self) -> Vec<&str> {
        match self {
            DependencyTable::Dependencies => vec!["dependencies"],
            DependencyTable::Group(name) => vec!["dependencies", name],
        }
    }

    /// What a lock calls the table in a package's `groups`: nothing for
    /// `[dependencies]`, else the group's name.
    pub fn group(&self) -> Option<&str> {
        match self {
            DependencyTable::Dependencies => None,
            DependencyTable::Group(name) => Some(name),
        }
    }
}

/// The item `table` is at in the manifest, when the manifest has it.
fn lookup<'a>(root: &'a Table, table: &DependencyTable) -> Option<&'a Item> {
    let path = table.path();
    let (first, rest) = path.split_first()?;
    rest.iter().try_fold(root.get(first)?, |item, step| {
        item.as_table_like()?.get(step)
    })
}

fn lookup_mut<'a>(root: &'a mut Table, table: &DependencyTable) -> Option<&'a mut Item> {
    let path = table.path();
    let (first, rest) = path.split_first()?;
    rest.iter().try_fold(root.get_mut(first)?, |item, step| {
        item.as_table_like_mut()?.get_mut(step)
    })
}

/// The manifest of a new project: `[project]` with its `name`, then `version`
/// and `labview = ">=<year>"` when given, and an empty `[dependencies]`. Built
/// through `toml_edit`, so a name with a quote or a backslash is still TOML.
pub fn skeleton(name: &str, version: Option<&str>, labview_year: Option<u32>) -> String {
    let mut project = Table::new();
    project.insert("name", Item::Value(name.into()));
    if let Some(version) = version {
        project.insert("version", Item::Value(version.into()));
    }
    if let Some(year) = labview_year {
        project.insert("labview", Item::Value(format!(">={year}").into()));
    }
    let mut doc = DocumentMut::new();
    doc.insert("project", Item::Table(project));
    doc.insert("dependencies", Item::Table(Table::new()));
    doc.to_string()
}

/// `text` with `[project].labview` set, preserving the rest of the manifest.
/// Returns an error when `[project]` is not a table.
pub fn set_project_labview(text: &str, labview: &str) -> Result<String> {
    let mut doc = parse(text)?;
    let project = doc
        .entry("project")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .context("[project] is not a table")?;
    project.insert("labview", Item::Value(labview.into()));
    Ok(render(text, &doc))
}

/// The name of the project in `root`: its folder's name, or `project` for a
/// path that ends in none (a drive root, or `..`).
pub fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_string())
}

/// `text` as the new file `path`. A file already there is left as it is and
/// the error is [`ErrorKind::AlreadyExists`](std::io::ErrorKind::AlreadyExists).
pub fn create_file(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(text.as_bytes()).inspect_err(|_| {
        // A partial file would make the next `lvpm init` refuse the folder.
        let _ = std::fs::remove_file(path);
    })
}

/// `text` with `name = "<constraint>"` in `table`: a new entry is added at the
/// end of the table (the table is appended to the file when it is missing), an
/// existing one changes its value only, keeping its same-line comment. An
/// entry that is a table, `{ github = "o/r", version = "1.0" }`, changes only
/// its `version`, and keeps an `index` it has.
pub fn set(text: &str, table: &DependencyTable, name: &str, constraint: &str) -> Result<String> {
    set_source_pinned(text, table, name, constraint, None)
}

/// [`set`], and with a `source_pin` the entry is also `index = "<source_pin>"`:
/// a short line becomes `{ version = "..", index = ".." }`, a table line gets
/// the key or has its own replaced. `None` leaves any `index` as it is.
pub fn set_source_pinned(
    text: &str,
    table: &DependencyTable,
    name: &str,
    constraint: &str,
    source_pin: Option<&str>,
) -> Result<String> {
    let mut doc = parse(text)?;
    refuse_dependency_group_name_collision(&doc, table, name)?;
    if lookup(&doc, table).is_none() {
        return match with_group_in_inline_groups(&mut doc, table, name, constraint, source_pin)? {
            true => Ok(render(text, &doc)),
            false => Ok(with_appended_table(
                text, table, name, constraint, source_pin,
            )),
        };
    }
    let entries = lookup_mut(&mut doc, table)
        .and_then(Item::as_table_like_mut)
        .with_context(|| format!("[{}] is not a table", table.key()))?;
    let changed = match entries.get_mut(name) {
        Some(entry) => set_entry(entry, constraint, source_pin),
        None => {
            entries.insert(name, Item::Value(new_entry(constraint, source_pin)));
            true
        }
    };
    if !changed {
        return Ok(text.to_string());
    }
    Ok(render(text, &doc))
}

fn refuse_dependency_group_name_collision(
    doc: &DocumentMut,
    table: &DependencyTable,
    name: &str,
) -> Result<()> {
    let Some(dependencies) = doc.get("dependencies").and_then(Item::as_table_like) else {
        return Ok(());
    };
    let conflicting_name = match table {
        DependencyTable::Dependencies => dependencies
            .get(name)
            .filter(|item| is_group_item(item))
            .map(|_| name),
        DependencyTable::Group(group) if group == name => dependencies
            .get(group)
            .filter(|item| !is_group_item(item))
            .map(|_| group.as_str()),
        DependencyTable::Group(_) => None,
    };
    if let Some(group) = conflicting_name {
        anyhow::bail!(
            "dependency name {name:?} conflicts with group {group:?}; \
             TOML cannot represent both under [dependencies]"
        );
    }
    Ok(())
}

fn is_group_item(item: &Item) -> bool {
    let has_dependency_key = |fields: &dyn toml_edit::TableLike| {
        fields
            .iter()
            .any(|(key, _)| matches!(key, "version" | "github" | "index" | "hooks" | "relink"))
    };
    if let Some(fields) = item.as_table_like() {
        !has_dependency_key(fields)
    } else {
        false
    }
}

/// A new entry's value: the constraint string, or with a source pin the table
/// that holds it.
fn new_entry(constraint: &str, source_pin: Option<&str>) -> Value {
    let Some(source) = source_pin else {
        return constraint.into();
    };
    let mut fields = InlineTable::new();
    fields.insert("version", constraint.into());
    fields.insert("index", source.into());
    fields.into()
}

/// Gives `entry` the constraint and the source pin, whether it is a string or
/// a table. False when it already had them, and nothing was touched.
fn set_entry(entry: &mut Item, constraint: &str, source_pin: Option<&str>) -> bool {
    let last_key = entry
        .as_inline_table()
        .and_then(|fields| fields.iter().last().map(|(key, _)| key.to_string()));
    let Some(fields) = entry.as_table_like_mut() else {
        let Some(source) = source_pin else {
            return set_string(entry, constraint);
        };
        let mut new = new_entry(constraint, Some(source));
        if let Item::Value(old) = &*entry {
            *new.decor_mut() = old.decor().clone();
        }
        *entry = Item::Value(new);
        return true;
    };
    let key_count_before = fields.len();
    // Both keys are set, so no `||`: the first change must not skip the second.
    let version_changed = set_key(fields, "version", constraint);
    let index_changed = source_pin.is_some_and(|source| set_key(fields, "index", source));
    if fields.len() > key_count_before {
        // The space before `}` was the old last value's; the new last value has its own.
        let old_last = entry.as_inline_table_mut().zip(last_key);
        if let Some(value) = old_last.and_then(|(fields, key)| fields.get_mut(&key)) {
            value.decor_mut().set_suffix("");
        }
    }
    version_changed | index_changed
}

/// Gives `fields` the string `value` under `key`; false when it already had it.
fn set_key(fields: &mut dyn toml_edit::TableLike, key: &str, value: &str) -> bool {
    match fields.get_mut(key) {
        Some(item) => set_string(item, value),
        None => {
            fields.insert(key, Item::Value(value.into()));
            true
        }
    }
}

/// Makes `item` the string `constraint`, keeping its decor (spaces and
/// comment). False when it already was that string, however quoted.
fn set_string(item: &mut Item, constraint: &str) -> bool {
    match item {
        Item::Value(old) if old.as_str() == Some(constraint) => false,
        Item::Value(old) => {
            let mut new = Value::from(constraint);
            *new.decor_mut() = old.decor().clone();
            *old = new;
            true
        }
        other => {
            *other = Item::Value(constraint.into());
            true
        }
    }
}

/// `text` with `[sources] <key> = { path = "<folder>" }`, and that key. The key
/// is the folder's name; one taken by another source, or one of the two names
/// `[sources]` reserves, gets `-2`, `-3`, ... after it. A source that already
/// names `folder` is kept, and the text comes back as it was.
pub fn set_path_source(text: &str, folder: &str) -> Result<(String, String)> {
    let mut doc = parse(text)?;
    let sources = doc
        .entry("sources")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .context("[sources] is not a table")?;
    // The manifest reader accepts `deps/`, `./deps` and `deps\`; they name the same folder.
    let same = |written: &str| {
        let flat = written.replace('\\', "/");
        flat.trim_end_matches('/').trim_start_matches("./") == folder
    };
    let named = |item: &Item| item.get("path").and_then(Item::as_str).is_some_and(same);
    if let Some((key, _)) = sources.iter().find(|(_, item)| named(item)) {
        return Ok((text.to_string(), key.to_string()));
    }
    let base = folder.rsplit('/').next().unwrap_or(folder);
    let taken =
        |key: &str| sources.contains_key(key) || ["defaults", "min-age-days"].contains(&key);
    let key = std::iter::once(base.to_string())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|key| !taken(key))
        .expect("an unused key");
    let mut entry = InlineTable::new();
    entry.insert("path", folder.into());
    sources.insert(&key, Item::Value(entry.into()));
    Ok((render(text, &doc), key))
}

/// `text` without the `name` entry of `table`: its own line, with any
/// same-line comment, and nothing else. Comment lines and blank lines above it
/// stay. The table header stays too, even when that was its last entry. Text
/// without such an entry comes back as it was.
pub fn remove(text: &str, table: &DependencyTable, name: &str) -> Result<String> {
    let doc = toml_edit::Document::parse(text).map_err(not_valid)?;
    let Some(item) = lookup(&doc, table) else {
        return Ok(text.to_string());
    };
    let entries = item
        .as_table_like()
        .with_context(|| format!("[{}] is not a table", table.key()))?;
    let Some((entry_key, entry)) = entries.get_key_value(name) else {
        return Ok(text.to_string());
    };
    let line = entry_key
        .span()
        .zip(entry.span())
        .and_then(|(key_span, value_span)| own_line(text, key_span.start, value_span.end));
    match line {
        Some(line) => Ok(format!("{}{}", &text[..line.start], &text[line.end..])),
        None => remove_through_document(text, table, name),
    }
}

/// The whole lines holding an entry that starts at `start` and ends at `end`,
/// when it is alone on them, apart from a comment after it. `None` for an
/// entry sharing its line with something else, such as one in an inline table.
fn own_line(text: &str, start: usize, end: usize) -> Option<std::ops::Range<usize>> {
    let line_start = text[..start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |at| end + at + 1);
    let before = &text[line_start..start];
    let after = text[end..line_end].trim_start_matches([' ', '\t']);
    let alone = before.chars().all(|c| c == ' ' || c == '\t')
        && (after.is_empty() || after.starts_with(['#', '\r', '\n']));
    alone.then_some(line_start..line_end)
}

/// The edit for an entry that is not on a line of its own: the document drops
/// it, comments attached to it included.
fn remove_through_document(text: &str, table: &DependencyTable, name: &str) -> Result<String> {
    let mut doc = parse(text)?;
    if let Some(entries) = lookup_mut(&mut doc, table).and_then(Item::as_table_like_mut) {
        entries.remove(name);
    }
    Ok(render(text, &doc))
}

/// [`set`] on the manifest at `path`. The file is written only if it changed.
pub fn set_file(path: &Path, table: &DependencyTable, name: &str, constraint: &str) -> Result<()> {
    edit_file(path, |text| set(text, table, name, constraint))
}

/// [`remove`] on the manifest at `path`. The file is written only if it changed.
pub fn remove_file(path: &Path, table: &DependencyTable, name: &str) -> Result<()> {
    edit_file(path, |text| remove(text, table, name))
}

fn edit_file(path: &Path, edit: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    let before = std::fs::read_to_string(path)
        .with_context(|| format!("reading manifest {}", path.display()))?;
    let after = edit(&before).with_context(|| format!("editing manifest {}", path.display()))?;
    if after != before {
        std::fs::write(path, after)
            .with_context(|| format!("writing manifest {}", path.display()))?;
    }
    Ok(())
}

fn parse(text: &str) -> Result<DocumentMut> {
    text.parse::<DocumentMut>().map_err(not_valid)
}

/// The parse error names the line and column and quotes the line.
fn not_valid(why: toml_edit::TomlError) -> anyhow::Error {
    anyhow::anyhow!("lvpm.toml is not valid TOML, so it was not edited: {why}")
}

/// `text` followed by a new `[table]` holding the one entry. Built by
/// appending, not through the document, so that every byte of `text` stays
/// exactly where it was (toml_edit would move a trailing blank line below the
/// new table). The table is set off by a blank line unless one is there.
fn with_appended_table(
    text: &str,
    table: &DependencyTable,
    name: &str,
    constraint: &str,
    source_pin: Option<&str>,
) -> String {
    let mut entries = Table::new();
    entries.insert(name, Item::Value(new_entry(constraint, source_pin)));
    let path = table.path();
    // The tables above the entries' own are implicit: no header of theirs is written.
    let nested = path[1..]
        .iter()
        .rev()
        .fold(Item::Table(entries), |inner, step| {
            let mut outer = Table::new();
            outer.set_implicit(true);
            outer.insert(step, inner);
            Item::Table(outer)
        });
    let mut fragment = DocumentMut::new();
    fragment.insert(path[0], nested);

    let eol = line_ending(text);
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
    if !out.is_empty() && !out.ends_with("\n\n") && !out.ends_with("\r\n\r\n") {
        out.push_str(eol);
    }
    out.push_str(&fragment.to_string().replace('\n', eol));
    out
}

/// Puts a new group into `dependencies = { .. }` when the manifest writes
/// dependencies as an inline table, which a `[dependencies.<name>]` header
/// cannot extend. False, and nothing touched, for any other manifest.
fn with_group_in_inline_groups(
    doc: &mut DocumentMut,
    table: &DependencyTable,
    name: &str,
    constraint: &str,
    source_pin: Option<&str>,
) -> Result<bool> {
    let DependencyTable::Group(group) = table else {
        return Ok(false);
    };
    let Some(groups) = doc.get_mut("dependencies").filter(|item| !item.is_table()) else {
        return Ok(false);
    };
    let groups = groups
        .as_table_like_mut()
        .context("[dependencies] is not a table")?;
    let mut entries = InlineTable::new();
    entries.insert(name, new_entry(constraint, source_pin));
    groups.insert(group, Item::Value(entries.into()));
    Ok(true)
}

/// The document as text. New lines use the file's own line ending: a file
/// whose every line ends in CRLF stays CRLF; anything else is left as it is.
fn render(original: &str, doc: &DocumentMut) -> String {
    let text = doc.to_string();
    match uses_crlf_throughout(original) {
        true => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        false => text,
    }
}

fn uses_crlf_throughout(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    crlf > 0 && crlf == text.matches('\n').count()
}

fn line_ending(text: &str) -> &'static str {
    match uses_crlf_throughout(text) {
        true => "\r\n",
        false => "\n",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DependencyTable::Dependencies;

    #[test]
    fn a_path_source_is_added_once_whatever_the_spelling_and_never_takes_a_reserved_key() {
        let base = "[project]\nname = \"a\"\n\n[sources]\ndefaults = false\n";
        let (text, key) = set_path_source(base, "deps").unwrap();
        assert_eq!(key, "deps");
        assert!(text.contains("deps = { path = \"deps\" }"), "{text}");
        for written in ["deps/", "./deps", "deps\\\\"] {
            let spelled = format!("{base}vendor = {{ path = \"{written}\" }}\n");
            let (again, key) = set_path_source(&spelled, "deps").unwrap();
            assert_eq!((again.as_str(), key.as_str()), (spelled.as_str(), "vendor"));
        }
        let taken = format!("{base}deps = \"https://example.test/idx\"\n");
        assert_eq!(set_path_source(&taken, "deps").unwrap().1, "deps-2");
        assert_eq!(set_path_source(base, "defaults").unwrap().1, "defaults-2");
    }

    const MANIFEST: &str = "\
# a header comment

[project]
name = \"fixture\"

[sources]
mirror = \"http://host/files\"
# the last word on sources

[dependencies]
alpha = \"1.0\"
beta = \">=1.0\"
";

    #[test]
    fn the_skeleton_without_a_version_is_what_venv_create_wrote_before_it_shared_it() {
        assert_eq!(
            skeleton("demo", None, Some(2026)),
            "[project]\nname = \"demo\"\nlabview = \">=2026\"\n\n[dependencies]\n"
        );
    }

    #[test]
    fn the_skeleton_puts_the_version_between_the_name_and_labview_and_leaves_out_what_is_not_given()
    {
        assert_eq!(
            skeleton("demo", Some("0.1.0"), Some(2023)),
            "[project]\nname = \"demo\"\nversion = \"0.1.0\"\nlabview = \">=2023\"\n\n[dependencies]\n"
        );
        assert_eq!(
            skeleton("demo", Some("0.1.0"), None),
            "[project]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\n"
        );
    }

    #[test]
    fn a_skeleton_name_with_a_quote_or_a_backslash_is_still_toml() {
        for name in ["a \"q\" name", r"back\slash", "tab\there"] {
            let text = skeleton(name, Some("0.1.0"), None);
            let parsed: toml::Table = text.parse().unwrap_or_else(|why| panic!("{text}: {why}"));
            assert_eq!(parsed["project"]["name"].as_str(), Some(name));
        }
    }

    #[test]
    fn a_skeleton_takes_a_dependency_like_any_manifest() {
        let after = set(
            &skeleton("demo", None, Some(2026)),
            &Dependencies,
            "alpha",
            ">=1.0",
        )
        .unwrap();
        assert_eq!(
            after,
            "[project]\nname = \"demo\"\nlabview = \">=2026\"\n\n[dependencies]\nalpha = \">=1.0\"\n"
        );
    }

    #[test]
    fn a_folders_name_is_the_projects_and_a_path_with_none_is_called_project() {
        assert_eq!(folder_name(Path::new("C:/Git/Serializer")), "Serializer");
        assert_eq!(folder_name(Path::new("Serializer")), "Serializer");
        assert_eq!(folder_name(Path::new("..")), "project");
    }

    #[test]
    fn a_file_is_created_once_and_a_second_create_leaves_it_as_it_is() {
        let dir = std::env::temp_dir().join(format!("lvpm-create-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lvpm.toml");

        create_file(&path, "first\n").unwrap();
        let again = create_file(&path, "second\n").unwrap_err();

        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_entry_is_one_added_line_at_the_end_of_its_table() {
        let after = set(MANIFEST, &Dependencies, "gamma", ">=1.0").unwrap();
        assert_eq!(after, format!("{MANIFEST}gamma = \">=1.0\"\n"));
    }

    #[test]
    fn a_new_entry_goes_before_the_tables_that_follow() {
        let text = "[dependencies]\nalpha = \"1.0\"\n\n[nipm.dependencies]\nx = \"1\"\n";
        let after = set(text, &Dependencies, "gamma", "*").unwrap();
        assert_eq!(
            after,
            "[dependencies]\nalpha = \"1.0\"\ngamma = \"*\"\n\n[nipm.dependencies]\nx = \"1\"\n"
        );
    }

    #[test]
    fn replacing_changes_the_value_and_keeps_the_comment_and_the_key_spelling() {
        let text = "[dependencies]\n\"alpha\" = '1.0'  # pinned for DQMH\n";
        let after = set(text, &Dependencies, "alpha", ">=2.0").unwrap();
        assert_eq!(
            after,
            "[dependencies]\n\"alpha\" = \">=2.0\"  # pinned for DQMH\n"
        );
    }

    #[test]
    fn removing_takes_the_line_and_keeps_the_header_of_an_emptied_table() {
        let after = remove(MANIFEST, &Dependencies, "alpha").unwrap();
        assert_eq!(after, MANIFEST.replace("alpha = \"1.0\"\n", ""));
        let text = "[dependencies]\nalpha = \"1.0\"\n";
        assert_eq!(
            remove(text, &Dependencies, "alpha").unwrap(),
            "[dependencies]\n"
        );
    }

    const COMMENTED: &str = "[dependencies]\n# the first\nalpha = \"1.0\"  # same line\n\n# the middle\nbeta = \">=1.0\"\n# the last\ngamma = \"*\"\n";

    #[test]
    fn removing_a_first_entry_keeps_the_comment_lines_above_it() {
        assert_eq!(
            remove(COMMENTED, &Dependencies, "alpha").unwrap(),
            "[dependencies]\n# the first\n\n# the middle\nbeta = \">=1.0\"\n# the last\ngamma = \"*\"\n"
        );
    }

    #[test]
    fn removing_a_middle_entry_keeps_the_comment_lines_above_it() {
        assert_eq!(
            remove(COMMENTED, &Dependencies, "beta").unwrap(),
            "[dependencies]\n# the first\nalpha = \"1.0\"  # same line\n\n# the middle\n# the last\ngamma = \"*\"\n"
        );
    }

    #[test]
    fn removing_a_last_entry_keeps_the_comment_lines_above_it() {
        assert_eq!(
            remove(COMMENTED, &Dependencies, "gamma").unwrap(),
            "[dependencies]\n# the first\nalpha = \"1.0\"  # same line\n\n# the middle\nbeta = \">=1.0\"\n# the last\n"
        );
    }

    #[test]
    fn removing_an_entry_keeps_comment_lines_in_a_crlf_file() {
        let crlf = COMMENTED.replace('\n', "\r\n");
        assert_eq!(
            remove(&crlf, &Dependencies, "beta").unwrap(),
            "[dependencies]\n# the first\nalpha = \"1.0\"  # same line\n\n# the middle\n# the last\ngamma = \"*\"\n"
                .replace('\n', "\r\n")
        );
        assert_eq!(
            remove(&crlf, &Dependencies, "gamma").unwrap(),
            COMMENTED
                .replace("gamma = \"*\"\n", "")
                .replace('\n', "\r\n")
        );
    }

    #[test]
    fn removing_the_last_entry_without_a_final_newline_works() {
        assert_eq!(
            remove(
                "[dependencies]\n# c\nalpha = \"1.0\"",
                &Dependencies,
                "alpha"
            )
            .unwrap(),
            "[dependencies]\n# c\n"
        );
    }

    #[test]
    fn an_entry_in_an_inline_table_is_removed_by_the_document() {
        assert_eq!(
            remove(
                "dependencies = { alpha = \"1.0\", beta = \"*\" }\n",
                &Dependencies,
                "alpha"
            )
            .unwrap(),
            "dependencies = { beta = \"*\" }\n"
        );
    }

    #[test]
    fn removing_what_is_not_there_changes_nothing() {
        assert_eq!(remove(MANIFEST, &Dependencies, "nope").unwrap(), MANIFEST);
        assert_eq!(
            remove(
                MANIFEST,
                &DependencyTable::Group("dev".to_string()),
                "alpha"
            )
            .unwrap(),
            MANIFEST
        );
    }

    #[test]
    fn a_missing_table_is_appended_after_a_blank_line() {
        let after = set(
            MANIFEST,
            &DependencyTable::Group("dev".to_string()),
            "caraya",
            ">=1.0",
        )
        .unwrap();
        assert_eq!(
            after,
            format!("{MANIFEST}\n[dependencies.dev]\ncaraya = \">=1.0\"\n")
        );
        let blank = format!("{MANIFEST}\n");
        assert_eq!(
            set(
                &blank,
                &DependencyTable::Group("dev".to_string()),
                "caraya",
                "*"
            )
            .unwrap(),
            format!("{blank}[dependencies.dev]\ncaraya = \"*\"\n")
        );
        assert_eq!(
            set("", &Dependencies, "a", "*").unwrap(),
            "[dependencies]\na = \"*\"\n"
        );
    }

    #[test]
    fn a_file_without_a_final_newline_gets_one_before_the_new_table() {
        let after = set(
            "[project]\nname = \"x\"",
            &DependencyTable::Group("dev".to_string()),
            "c",
            "*",
        )
        .unwrap();
        assert_eq!(
            after,
            "[project]\nname = \"x\"\n\n[dependencies.dev]\nc = \"*\"\n"
        );
    }

    #[test]
    fn an_equal_value_comes_back_untouched_whatever_its_quoting() {
        let text = "[dependencies]\nalpha = '1.0'   # x\n";
        assert_eq!(set(text, &Dependencies, "alpha", "1.0").unwrap(), text);
    }

    #[test]
    fn a_table_line_changes_only_its_version_and_keeps_github_and_the_comment() {
        let text = "[dependencies]\nalpha = { github = \"o/r\", version = \"1.0\" }  # pinned\nbeta = \">=1.0\"\n";
        assert_eq!(
            set(text, &Dependencies, "alpha", ">=2.0").unwrap(),
            "[dependencies]\nalpha = { github = \"o/r\", version = \">=2.0\" }  # pinned\nbeta = \">=1.0\"\n"
        );
        let reversed = "[dependencies]\nalpha = { version = '1.0',   github = \"o/r\" }\n";
        assert_eq!(
            set(reversed, &Dependencies, "alpha", "*").unwrap(),
            "[dependencies]\nalpha = { version = \"*\",   github = \"o/r\" }\n"
        );
    }

    #[test]
    fn a_table_line_keeps_hooks_when_its_version_changes() {
        let text = "[dependencies]\nalpha = { version = \"1.0\", hooks = \"run\" }\n";
        assert_eq!(
            set(text, &Dependencies, "alpha", "2.0").unwrap(),
            "[dependencies]\nalpha = { version = \"2.0\", hooks = \"run\" }\n"
        );
    }

    #[test]
    fn a_table_line_with_the_same_version_comes_back_byte_identical() {
        let text = "[dependencies.dev]\nalpha = {github='o/r',  version = '1.0' }   # x\n";
        assert_eq!(
            set(
                text,
                &DependencyTable::Group("dev".to_string()),
                "alpha",
                "1.0"
            )
            .unwrap(),
            text
        );
    }

    #[test]
    fn a_table_without_a_version_gets_one_and_keeps_its_other_keys() {
        let after = set(
            "[dependencies]
alpha = { github = \"o/r\" }
",
            &Dependencies,
            "alpha",
            "*",
        )
        .unwrap();
        let parsed: toml::Table = after.parse().unwrap();
        assert_eq!(
            parsed["dependencies"]["alpha"],
            toml::Value::Table(
                "github = \"o/r\"
version = \"*\"
"
                .parse::<toml::Table>()
                .unwrap()
            ),
            "{after}"
        );
    }

    #[test]
    fn a_table_written_as_its_own_section_changes_only_its_version() {
        let text = "[dependencies.alpha]\ngithub = \"o/r\"  # the repo\nversion = \"1.0\"\n";
        assert_eq!(
            set(text, &Dependencies, "alpha", ">=2.0").unwrap(),
            "[dependencies.alpha]\ngithub = \"o/r\"  # the repo\nversion = \">=2.0\"\n"
        );
    }

    /// `text` read back: the `[dependencies]` entry `name`, as TOML.
    fn entry_of(text: &str, name: &str) -> toml::Value {
        let parsed: toml::Table = text.parse().unwrap_or_else(|why| panic!("{text}: {why}"));
        parsed["dependencies"][name].clone()
    }

    fn pinned(version: &str, source: &str) -> toml::Value {
        let fields = format!("version = \"{version}\"\nindex = \"{source}\"\n");
        toml::Value::Table(fields.parse().unwrap())
    }

    #[test]
    fn a_short_line_becomes_a_table_that_holds_the_version_and_the_source_pin() {
        let after =
            set_source_pinned(MANIFEST, &Dependencies, "alpha", ">=2.0", Some("mirror")).unwrap();
        assert_eq!(entry_of(&after, "alpha"), pinned(">=2.0", "mirror"));
        assert_eq!(entry_of(&after, "beta"), toml::Value::from(">=1.0"));
    }

    #[test]
    fn a_short_line_keeps_its_comment_when_it_becomes_a_table() {
        let text = "[dependencies]\nalpha = \"1.0\"  # for DQMH\n";
        assert_eq!(
            set_source_pinned(text, &Dependencies, "alpha", "1.0", Some("mirror")).unwrap(),
            "[dependencies]\nalpha = { version = \"1.0\", index = \"mirror\" }  # for DQMH\n"
        );
    }

    #[test]
    fn a_new_entry_with_a_source_pin_is_a_table_in_each_kind_of_table() {
        let new = |text: &str, table: &DependencyTable| {
            let after = set_source_pinned(text, table, "gamma", "*", Some("mirror")).unwrap();
            let parsed: toml::Table = after.parse().unwrap_or_else(|why| panic!("{after}: {why}"));
            let mut value = &parsed[table.path()[0]];
            for step in &table.path()[1..] {
                value = &value[step];
            }
            value["gamma"].clone()
        };
        let expected = pinned("*", "mirror");
        assert_eq!(new(MANIFEST, &Dependencies), expected);
        assert_eq!(
            new(MANIFEST, &DependencyTable::Group("dev".to_string())),
            expected
        );
        assert_eq!(new(MANIFEST, &ci()), expected);
        assert_eq!(new("[project]\nname = \"x\"\n", &Dependencies), expected);
        assert_eq!(
            new("dependencies = { docs = { sphinx = \"*\" } }\n", &ci()),
            expected
        );
    }

    #[test]
    fn a_package_cannot_replace_a_group_with_the_same_name() {
        let text = "[dependencies.tools]\nbeta = \"*\"\n";
        let error = set(text, &Dependencies, "tools", "*").unwrap_err();
        assert!(
            error.to_string().contains("conflicts with group \"tools\""),
            "{error:#}"
        );
        assert_eq!(text, "[dependencies.tools]\nbeta = \"*\"\n");
    }

    #[test]
    fn a_table_line_without_an_index_gets_one_and_keeps_its_comment_and_its_other_keys() {
        let text = "[dependencies]\nalpha = { version = \"1.0\" }  # pinned\nbeta = \"*\"\n";
        assert_eq!(
            set_source_pinned(text, &Dependencies, "alpha", "1.0", Some("mirror")).unwrap(),
            "[dependencies]\nalpha = { version = \"1.0\", index = \"mirror\" }  # pinned\nbeta = \"*\"\n"
        );
    }

    #[test]
    fn a_different_index_is_replaced_and_the_same_one_is_left_alone() {
        let text = "[dependencies]\nalpha = { index = 'first',   version = \"1.0\" }  # x\n";
        assert_eq!(
            set_source_pinned(text, &Dependencies, "alpha", "1.0", Some("second")).unwrap(),
            "[dependencies]\nalpha = { index = \"second\",   version = \"1.0\" }  # x\n"
        );
        assert_eq!(
            set_source_pinned(text, &Dependencies, "alpha", "1.0", Some("first")).unwrap(),
            text
        );
    }

    #[test]
    fn a_new_version_and_a_new_index_are_both_written() {
        let text = "[dependencies]\nalpha = { version = \"1.0\", index = \"first\" }\n";
        assert_eq!(
            set_source_pinned(text, &Dependencies, "alpha", ">=2.0", Some("second")).unwrap(),
            "[dependencies]\nalpha = { version = \">=2.0\", index = \"second\" }\n"
        );
    }

    #[test]
    fn no_source_pin_changes_only_the_version_of_a_pinned_line() {
        let text = "[dependencies]\nalpha = { version = \"1.0\", index = \"first\" }  # x\n";
        assert_eq!(
            set(text, &Dependencies, "alpha", "2.0").unwrap(),
            "[dependencies]\nalpha = { version = \"2.0\", index = \"first\" }  # x\n"
        );
        assert_eq!(set(text, &Dependencies, "alpha", "1.0").unwrap(), text);
    }

    #[test]
    fn a_table_written_as_its_own_section_gets_an_index_key() {
        let text = "[dependencies.alpha]\nversion = \"1.0\"  # the version\n";
        assert_eq!(
            set_source_pinned(text, &Dependencies, "alpha", "1.0", Some("mirror")).unwrap(),
            "[dependencies.alpha]\nversion = \"1.0\"  # the version\nindex = \"mirror\"\n"
        );
    }

    #[test]
    fn the_same_pinned_edit_twice_is_byte_identical() {
        let once =
            set_source_pinned(MANIFEST, &Dependencies, "alpha", "2.0", Some("mirror")).unwrap();
        let twice =
            set_source_pinned(&once, &Dependencies, "alpha", "2.0", Some("mirror")).unwrap();
        assert_eq!(twice, once);
        let new_once =
            set_source_pinned(MANIFEST, &Dependencies, "gamma", "*", Some("mirror")).unwrap();
        let new_twice =
            set_source_pinned(&new_once, &Dependencies, "gamma", "*", Some("mirror")).unwrap();
        assert_eq!(new_twice, new_once);
    }

    #[test]
    fn removing_a_table_entry_drops_the_whole_entry_and_keeps_the_rest() {
        let inline = "[dependencies]
# the first
alpha = { github = \"o/r\", version = \"1.0\" }  # pinned
beta = \">=1.0\"
";
        assert_eq!(
            remove(inline, &Dependencies, "alpha").unwrap(),
            "[dependencies]
# the first
beta = \">=1.0\"
"
        );
        let section = "[dependencies]
beta = \">=1.0\"

# the first
[dependencies.alpha]
github = \"o/r\"
version = \"1.0\"
";
        let after = remove(section, &Dependencies, "alpha").unwrap();
        let parsed: toml::Table = after.parse().unwrap();
        assert_eq!(
            parsed["dependencies"].as_table().unwrap().len(),
            1,
            "{after}"
        );
        assert!(after.contains("beta = \">=1.0\""), "{after}");
    }

    #[test]
    fn crlf_files_stay_crlf_for_every_edit() {
        let crlf = MANIFEST.replace('\n', "\r\n");
        for after in [
            set(&crlf, &Dependencies, "gamma", "*").unwrap(),
            set(
                &crlf,
                &DependencyTable::Group("dev".to_string()),
                "caraya",
                "*",
            )
            .unwrap(),
            remove(&crlf, &Dependencies, "alpha").unwrap(),
        ] {
            assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
        }
        assert_eq!(
            set(&crlf, &Dependencies, "gamma", "*").unwrap(),
            format!("{crlf}gamma = \"*\"\r\n")
        );
    }

    #[test]
    fn invalid_toml_is_refused_naming_the_line() {
        let text = "[project]\nname = \"x\"\n\n[dependencies]\nalpha 1.0\n";
        let why = format!("{:#}", set(text, &Dependencies, "gamma", "*").unwrap_err());
        assert!(why.contains("line 5"), "{why}");
        assert!(why.contains("alpha 1.0"), "{why}");
        assert!(remove(text, &Dependencies, "alpha").is_err());
    }

    #[test]
    fn a_dependencies_value_that_is_not_a_table_is_an_error() {
        assert!(set("dependencies = 3\n", &Dependencies, "a", "*").is_err());
        assert!(remove("dependencies = 3\n", &Dependencies, "a").is_err());
    }

    fn ci() -> DependencyTable {
        DependencyTable::Group("ci".to_string())
    }

    #[test]
    fn a_tables_key_is_its_header_and_a_group_is_nested_under_dependencies() {
        assert_eq!(Dependencies.key(), "dependencies");
        assert_eq!(
            DependencyTable::Group("dev".to_string()).key(),
            "dependencies.dev"
        );
        assert_eq!(ci().key(), "dependencies.ci");
    }

    #[test]
    fn a_missing_group_table_is_appended_with_its_nested_header() {
        let after = set(MANIFEST, &ci(), "ci_tools", ">=2.0").unwrap();
        assert_eq!(
            after,
            format!(
                "{MANIFEST}
[dependencies.ci]
ci_tools = \">=2.0\"
"
            )
        );
    }

    #[test]
    fn a_new_group_goes_beside_the_groups_that_are_there() {
        let text = "[dependencies.docs]
sphinx = \"*\"
";
        assert_eq!(
            set(text, &ci(), "ci_tools", "*").unwrap(),
            "[dependencies.docs]
sphinx = \"*\"

[dependencies.ci]
ci_tools = \"*\"
"
        );
    }

    #[test]
    fn an_entry_set_in_an_existing_group_changes_that_group_and_keeps_every_other_byte() {
        let text = "[dependencies.docs]
sphinx = \"*\"

[dependencies.ci]
# tools
ci_tools = \"1.0\"  # pinned

[dependencies]
alpha = \"1.0\"
";
        assert_eq!(
            set(text, &ci(), "ci_tools", ">=2.0").unwrap(),
            text.replace("ci_tools = \"1.0\"", "ci_tools = \">=2.0\"")
        );
        assert_eq!(
            set(text, &ci(), "other", "*").unwrap(),
            text.replace(
                "# pinned
",
                "# pinned
other = \"*\"
"
            )
        );
    }

    #[test]
    fn removing_from_a_group_takes_its_line_and_leaves_the_other_tables_alone() {
        let text = "[dependencies]
ci_tools = \"*\"

[dependencies.ci]
ci_tools = \"*\"
beta = \"1.0\"
";
        assert_eq!(
            remove(text, &ci(), "ci_tools").unwrap(),
            "[dependencies]
ci_tools = \"*\"

[dependencies.ci]
beta = \"1.0\"
"
        );
    }

    #[test]
    fn removing_from_a_group_that_is_not_there_changes_nothing() {
        assert_eq!(remove(MANIFEST, &ci(), "alpha").unwrap(), MANIFEST);
        let other = "[dependencies.docs]
alpha = \"*\"
";
        assert_eq!(remove(other, &ci(), "alpha").unwrap(), other);
    }

    #[test]
    fn an_entry_in_an_inline_group_is_removed_by_the_document() {
        assert_eq!(
            remove(
                "[dependencies]
ci = { a = \"1.0\", b = \"*\" }
",
                &ci(),
                "a"
            )
            .unwrap(),
            "[dependencies]
ci = { b = \"*\" }
"
        );
    }

    #[test]
    fn a_new_group_goes_into_an_inline_dependency_groups_table_and_keeps_the_others() {
        let text = "dependencies = { docs = { sphinx = \"*\" } }

[project]
name = \"x\"
";
        let after = set(text, &ci(), "ci_tools", ">=2.0").unwrap();
        let parsed: toml::Table = after.parse().unwrap_or_else(|why| panic!("{after}: {why}"));
        assert_eq!(parsed["dependencies"]["docs"]["sphinx"].as_str(), Some("*"));
        assert_eq!(
            parsed["dependencies"]["ci"]["ci_tools"].as_str(),
            Some(">=2.0")
        );
    }

    #[test]
    fn a_dependency_groups_value_that_is_not_a_table_is_an_error_when_a_group_is_added() {
        assert!(set("dependencies = 3\n", &ci(), "a", "*").is_err());
    }

    #[test]
    fn a_group_that_is_not_a_table_is_an_error() {
        let text = "[dependencies]
ci = 3
";
        assert!(set(text, &ci(), "a", "*").is_err());
        assert!(remove(text, &ci(), "a").is_err());
    }

    #[test]
    fn files_are_written_only_when_the_text_changed() {
        let dir = std::env::temp_dir().join(format!("lvpm-manifest-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lvpm.toml");
        std::fs::write(&path, MANIFEST).unwrap();
        let long_ago =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();

        set_file(&path, &Dependencies, "alpha", "1.0").unwrap();
        remove_file(&path, &Dependencies, "nope").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            long_ago
        );

        set_file(&path, &Dependencies, "alpha", "2.0").unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("alpha = \"2.0\"")
        );
        assert_ne!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            long_ago
        );

        remove_file(&path, &Dependencies, "alpha").unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("alpha"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
