//! Steps of the documentation scenarios: the CLI's own `--help`, read the way a
//! user reads it, against the usage guide (docs/usage.md).
//!
//! The command tree is enumerated from the built binary's `-h` output, so the
//! test sees what the user sees and needs no access to the clap definitions.

use crate::CliWorld;
use cucumber::{then, when};
use std::path::Path;

/// The flags the lock workflow adds or relies on. Each must exist and be in the usage guide.
const LOCK_FLAGS: &[&str] = &[
    "--locked",
    "--frozen",
    "--no-locked",
    "--group",
    "--with",
    "--without",
    "--check",
    "--upgrade",
    "--upgrade-package",
];

/// A subcommand or a flag, as `-h` lists it.
#[derive(Debug)]
struct Item {
    /// `venv create`, or `lock --check`.
    name: String,
    has_help: bool,
}

/// What a documentation scenario has read.
#[derive(Debug, Default)]
pub struct DocsState {
    subcommands: Vec<Item>,
    flags: Vec<Item>,
    readme_section: String,
    /// Where the release template's attest step sits among its lines.
    attest_step: usize,
    /// The file the scenario read and its text.
    read: (String, String),
    /// The steps of that file that use the action a scenario asked about, each as
    /// its trimmed lines.
    steps_using: Vec<Vec<String>>,
}

/// Names, each with whether the page says anything about it.
type Listed = Vec<(String, bool)>;

/// The items of one `-h` page: its subcommands and its flags, each with
/// whether it says anything. Items sit at an indent of 2 or 6; whatever is
/// indented further, under an item, is its help.
fn parse_help(page: &str) -> (Listed, Listed) {
    let (mut commands, mut flags): (Listed, Listed) = Default::default();
    let mut section = "";
    for line in page.lines() {
        let indent = line.len() - line.trim_start().len();
        let text = line.trim();
        if indent == 0 {
            section = text.trim_end_matches(':');
            continue;
        }
        let list = match section {
            "Commands" => &mut commands,
            "Options" | "Arguments" => &mut flags,
            _ => continue,
        };
        if indent > 6 {
            if let Some(last) = list.last_mut() {
                last.1 = true;
            }
            continue;
        }
        let (spec, help) = text.split_once("  ").unwrap_or((text, ""));
        let name = match section {
            "Commands" => spec.to_string(),
            _ => spec
                .split([' ', ','])
                .find(|word| word.starts_with("--"))
                .unwrap_or(spec)
                .to_string(),
        };
        list.push((name, !help.trim().is_empty()));
    }
    (commands, flags)
}

impl CliWorld {
    /// Read `lvpm <path> -h` and every subcommand page under it.
    fn walk_command_tree(&mut self, path: &str) {
        self.run(&format!("lvpm {path} -h"), None);
        assert_eq!(self.output().exit_code, 0, "{}", self.printed());
        let (commands, flags) = parse_help(&self.output().stdout);
        for (flag, has_help) in flags {
            let name = format!("{path} {flag}").trim().to_string();
            self.docs.flags.push(Item { name, has_help });
        }
        for (command, has_help) in commands.into_iter().filter(|(name, _)| name != "help") {
            let name = format!("{path} {command}").trim().to_string();
            self.docs.subcommands.push(Item {
                name: name.clone(),
                has_help,
            });
            self.walk_command_tree(&name);
        }
    }
}

fn usage_guide() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/usage.md");
    let text = std::fs::read_to_string(&path).expect("read docs/usage.md");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[when("the CLI's command tree is enumerated")]
async fn enumerate_the_command_tree(world: &mut CliWorld) {
    world.walk_command_tree("");
    // Not vacuous: the tree holds what this slice documents.
    let walked = |name: &str| world.docs.subcommands.iter().any(|item| item.name == name);
    assert!(
        walked("sync") && walked("venv create"),
        "the walk missed commands: {:?}",
        world.docs.subcommands
    );
}

#[then("every subcommand and every flag has a non-empty help text")]
async fn everything_has_help(world: &mut CliWorld) {
    let silent: Vec<_> = world
        .docs
        .subcommands
        .iter()
        .chain(&world.docs.flags)
        .filter(|item| !item.has_help)
        .map(|item| item.name.as_str())
        .collect();
    assert!(silent.is_empty(), "no help text: {silent:#?}");
}

#[then("every subcommand and every lock-related flag appears in the usage guide")]
async fn everything_is_in_the_readme(world: &mut CliWorld) {
    let guide = usage_guide();
    let undocumented: Vec<_> = world
        .docs
        .subcommands
        .iter()
        .filter(|item| !guide.contains(&format!("lvpm {}", item.name)))
        .map(|item| format!("lvpm {}", item.name))
        .collect();
    assert!(
        undocumented.is_empty(),
        "not in the usage guide: {undocumented:#?}"
    );
    for flag in LOCK_FLAGS {
        let in_the_tree = world
            .docs
            .flags
            .iter()
            .any(|item| item.name.ends_with(&format!(" {flag}")));
        assert!(in_the_tree, "{flag} is not a flag of any command");
        assert!(guide.contains(flag), "{flag} is not in the usage guide");
    }
}

#[then("it says that in a project bare install is sync and a named install is add")]
async fn install_help_says_what_it_does_in_a_project(world: &mut CliWorld) {
    let help = world
        .output()
        .stdout
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for phrase in [
        "bare install is `lvpm sync`",
        "a named install adds the package to lvpm.toml",
        "`add` is the same command",
    ] {
        assert!(help.contains(phrase), "`{phrase}` is not in:\n{help}");
    }
}

#[then(expr = "it names the manifest key {string}")]
async fn help_names_the_manifest_key(world: &mut CliWorld, key: String) {
    let help = world
        .output()
        .stdout
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let quoted = format!("manifest's `{key}`");
    assert!(help.contains(&quoted), "`{quoted}` is not in:\n{help}");
}

#[when("the usage guide's add section is read")]
async fn read_the_add_section(world: &mut CliWorld) {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/usage.md"))
        .expect("read docs/usage.md");
    world.docs.readme_section = section_of(&text, "Adding");
}

#[then(expr = "it shows a quoted example {string} for PowerShell and cmd")]
async fn the_section_shows_the_quoted_example(world: &mut CliWorld, example: String) {
    let section = &world.docs.readme_section;
    // The feature file escapes the quotes inside the quoted string.
    let example = example.replace("\\\"", "\"");
    assert!(
        section.contains(&example),
        "`{example}` is not in:\n{section}"
    );
    for shell in ["PowerShell", "cmd"] {
        assert!(
            section.contains(shell),
            "{shell} is not named in:\n{section}"
        );
    }
}

/// Every key `[distribution]` accepts.
const DISTRIBUTION_KEYS: &[&str] = &[
    "top-level-library",
    "kinds",
    "vendor",
    "display-name",
    "install-dir",
];

/// The usage guide's heading for the note on moving off `[distribution.vip]`.
const UPGRADE_HEADING: &str = "### Upgrading from [distribution.vip]";

pub(super) fn repo_file(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
        .unwrap_or_else(|why| panic!("read {path}: {why}"))
        .replace("\r\n", "\n")
}

/// The fenced `toml` blocks of `text`.
fn toml_blocks(text: &str) -> Vec<&str> {
    text.split("```toml\n")
        .skip(1)
        .map(|block| block.split("```").next().unwrap_or_default())
        .collect()
}

/// The keys at the start of lines of `[table]` in a TOML snippet.
fn keys_of_table(snippet: &str, table: &str) -> Vec<String> {
    let mut in_table = false;
    let mut keys = Vec::new();
    for line in snippet.lines() {
        if line.starts_with('[') {
            in_table = line.trim_end() == format!("[{table}]");
        } else if in_table && let Some((key, _)) = line.split_once('=') {
            keys.push(key.trim().to_string());
        }
    }
    keys
}

#[then(
    "docs/usage.md has a command-table line for lvpm build, names the .lvpkg output, and documents vendor, display-name and install-dir under [distribution]"
)]
async fn usage_documents_build(_: &mut CliWorld) {
    let guide = repo_file("docs/usage.md");
    let row = guide
        .lines()
        .find(|line| {
            line.split('|')
                .nth(1)
                .is_some_and(|cell| cell.trim() == "`lvpm build`")
        })
        .expect("no command-table line for lvpm build");
    assert!(
        row.contains(".lvpkg"),
        "the lvpm build row does not name .lvpkg: {row}"
    );
    let section = guide
        .split_once("## Building a package")
        .expect("usage.md has a Building a package section")
        .1;
    assert!(
        section.contains("dist/<name>-<version>.lvpkg"),
        "the Building section does not name the .lvpkg output"
    );
    // The first example, which comes before the upgrade note.
    let example = toml_blocks(section)[0];
    let documented = keys_of_table(example, "distribution");
    let missing: Vec<_> = DISTRIBUTION_KEYS
        .iter()
        .filter(|key| !documented.iter().any(|d| d == *key))
        .collect();
    assert!(
        missing.is_empty(),
        "[distribution] keys not documented: {missing:?} (found {documented:?})"
    );
}

#[then("docs/usage.md mentions [distribution.vip] only in its upgrade note")]
async fn usage_mentions_vip_only_in_the_upgrade_note(_: &mut CliWorld) {
    let guide = repo_file("docs/usage.md");
    let (before, rest) = guide
        .split_once(UPGRADE_HEADING)
        .expect("usage.md has no upgrade note");
    // The note runs to the next heading.
    let end = rest.find("\n#").map_or(rest.len(), |i| i + 1);
    let (note, after) = rest.split_at(end);
    for (name, text) in [("before", before), ("after", after)] {
        assert!(
            !text.contains("[distribution.vip"),
            "usage.md mentions [distribution.vip] {name} the upgrade note"
        );
    }
    let snippets = toml_blocks(note);
    assert_eq!(
        snippets.len(),
        2,
        "the upgrade note holds a before and an after"
    );
    assert!(
        snippets[0].contains("[distribution.vip]") && snippets[0].contains("formats"),
        "the before snippet does not show the old keys:\n{}",
        snippets[0]
    );
    assert!(
        !snippets[1].contains("distribution.vip") && !snippets[1].contains("formats"),
        "the after snippet still shows an old key:\n{}",
        snippets[1]
    );
    assert!(
        keys_of_table(snippets[1], "distribution").contains(&"vendor".to_string()),
        "the after snippet does not hold vendor under [distribution]"
    );
}

#[then("README.md shows lvpm build writing a .lvpkg")]
async fn readme_shows_build(_: &mut CliWorld) {
    let text = repo_file("README.md");
    assert!(
        text.lines()
            .any(|line| line.starts_with("$ lvpm build") && line.contains(".lvpkg")),
        "README.md does not show lvpm build writing a .lvpkg"
    );
}

#[then("ADR 1's example has no formats and no [distribution.vip]")]
async fn adr_1_example_is_current(_: &mut CliWorld) {
    let adr = repo_file("docs/adr/0001-manifest-project-and-distribution.md");
    let example = toml_blocks(&adr)
        .into_iter()
        .find(|block| block.contains("[distribution]\n"))
        .expect("ADR 1 has a [distribution] example");
    assert!(
        keys_of_table(example, "distribution").contains(&"vendor".to_string()),
        "ADR 1's example does not hold vendor under [distribution]:\n{example}"
    );
    for gone in ["formats", "[distribution.vip"] {
        assert!(
            !example.contains(gone),
            "ADR 1's example still has {gone}:\n{example}"
        );
    }
}

#[then(
    "no tracked file outside the history names the .vip writer, the VIPM probe or the S1b feature"
)]
async fn nothing_names_the_deleted_writer(_: &mut CliWorld) {
    // Built from parts, so that this file does not name them itself.
    let needles = [
        ["spec", "::", "write"].concat(),
        ["vipm", "_probe"].concat(),
        ["s1b-vip", "-in-vipm"].concat(),
    ];
    // The history: the specs, plans and ADRs that tell what happened, and the
    // tooling's own append-only logs.
    let history = ["docs/specs/", "plans/", "docs/adr/", "metrics/", ".claude/"];
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let listed = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .expect("run git ls-files");
    assert!(listed.status.success(), "git ls-files failed");
    let listed = String::from_utf8(listed.stdout).expect("file names are UTF-8");
    let files: Vec<_> = listed.split('\0').filter(|f| !f.is_empty()).collect();
    assert!(
        files.contains(&"docs/usage.md"),
        "git ls-files does not list the repository"
    );
    let mut hits = Vec::new();
    for file in files
        .iter()
        .filter(|file| !history.iter().any(|h| file.starts_with(h)))
    {
        // A file the index lists but the work tree no longer has names nothing.
        let Ok(bytes) = std::fs::read(root.join(file)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        hits.extend(
            needles
                .iter()
                .filter(|needle| text.contains(needle.as_str()))
                .map(|needle| format!("{file}: {needle}")),
        );
    }
    assert!(
        hits.is_empty(),
        "the deleted writer is still named:\n{}",
        hits.join("\n")
    );
}

#[then("docs/usage.md has a command-table line for lvpm publish")]
async fn usage_lists_publish(_: &mut CliWorld) {
    assert!(
        usage_guide().contains("| `lvpm publish --to <folder>` |"),
        "no command-table line for lvpm publish"
    );
}

#[then(
    regex = r#"^docs/usage\.md's section "([^"]+)" follows "([^"]+)" and holds "([^"]+)" and "([^"]+)"$"#
)]
async fn usage_section_follows(
    _: &mut CliWorld,
    section: String,
    after: String,
    a: String,
    b: String,
) {
    let guide = usage_guide();
    let (before, rest) = guide
        .split_once(&format!("## {section}"))
        .unwrap_or_else(|| panic!("usage.md has no {section} section"));
    assert!(
        before.contains(&format!("## {after}")),
        "{section} does not follow {after}"
    );
    let body = rest.split(" ## ").next().unwrap_or(rest);
    for want in [a, b] {
        assert!(body.contains(&want), "{section} does not say {want}");
    }
}

#[then("README.md shows lvpm publish")]
async fn readme_shows_publish(_: &mut CliWorld) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md");
    let text = std::fs::read_to_string(&path).expect("read README.md");
    assert!(
        text.contains("$ lvpm publish --to"),
        "README.md does not show lvpm publish"
    );
}

/// First cell of each table row in `text`, without its backticks.
fn first_cells(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix('|'))
        .filter_map(|row| row.split('|').next())
        .map(|cell| cell.trim().trim_matches('`').to_string())
        .collect()
}

#[then(regex = r#"^docs/usage\.md lists "([^"]+)" and "([^"]+)" in its command table$"#)]
async fn usage_lists_commands(_: &mut CliWorld, a: String, b: String) {
    let guide = repo_file("docs/usage.md");
    let table = guide
        .split("\n## ")
        .nth(1)
        .expect("usage.md has a Commands section");
    let cells = first_cells(table);
    for command in [a, b] {
        assert!(
            cells
                .iter()
                .any(|cell| *cell == command || cell.starts_with(&format!("{command} "))),
            "no command-table line for {command}"
        );
    }
}

#[then(regex = r#"^(README\.md|docs/usage\.md) has a "([^"]+)" section containing (".+")$"#)]
async fn usage_section_contains(_: &mut CliWorld, doc: String, heading: String, quoted: String) {
    let body = heading_section(&doc, &heading);
    // `"a", "b" and "c"` splits on its quotes into text at the odd positions.
    for want in quoted.split('"').skip(1).step_by(2) {
        assert!(body.contains(want), "{doc} {heading} does not say {want}");
    }
}

#[then(regex = r#"^README\.md has a "([^"]+)" section where "([^"]+)" comes before "([^"]+)"$"#)]
async fn readme_section_orders(_: &mut CliWorld, heading: String, first: String, then: String) {
    let body = heading_section("README.md", &heading);
    let at = |want: &str| {
        body.find(want)
            .unwrap_or_else(|| panic!("{heading} does not say {want}"))
    };
    assert!(
        at(&first) < at(&then),
        "{heading} says {then} before {first}"
    );
}

/// `heading`'s section of `doc`, up to the next heading of the same level; its
/// deeper parts are inside.
fn heading_section(doc: &str, heading: &str) -> String {
    let text = repo_file(doc);
    let (_, rest) = text
        .split_once(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("{doc} has no {heading} section"));
    let level = heading.split(' ').next().unwrap_or("##");
    let end = rest.find(&format!("\n{level} ")).unwrap_or(rest.len());
    rest[..end].to_string()
}

#[then(regex = r#"^docs/(usage|manifest|reference/json-output)\.md (?:mentions|names) "([^"]+)"$"#)]
async fn doc_mentions(_: &mut CliWorld, doc: String, text: String) {
    let file = format!("docs/{doc}.md");
    // Prose wraps: compare with every run of whitespace as one space.
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        squash(&repo_file(&file)).contains(&squash(&text)),
        "{file} does not mention {text}"
    );
}

#[then(regex = r#"^docs/(usage|manifest)\.md does not mention "([^"]+)"$"#)]
async fn doc_does_not_mention(_: &mut CliWorld, doc: String, text: String) {
    let file = format!("docs/{doc}.md");
    assert!(
        !repo_file(&file).contains(&text),
        "{file} still mentions {text}"
    );
}

#[then(regex = r#"^docs/cli\.md does not list ([a-z]+) as missing$"#)]
async fn cli_does_not_list_as_missing(_: &mut CliWorld, command: String) {
    let cli = repo_file("docs/cli.md");
    let (_, rest) = cli
        .split_once("\n## Missing\n")
        .expect("cli.md has a Missing section");
    let missing = rest.split("\n## ").next().unwrap_or(rest);
    assert!(
        !first_cells(missing).contains(&command),
        "docs/cli.md still lists {command} as missing"
    );
}

#[then(regex = r#"^docs/vision/vipm-cli-comparison\.md says (\S+) is not planned$"#)]
async fn comparison_says_not_planned(_: &mut CliWorld, what: String) {
    let comparison = repo_file("docs/vision/vipm-cli-comparison.md");
    assert!(
        comparison
            .lines()
            .any(|line| line.contains(&what) && line.contains("not planned")),
        "vipm-cli-comparison.md has no line saying {what} is not planned"
    );
}

const RELEASE_TEMPLATE: &str = ".github/workflow-templates/lvpm-release.yml";

/// The template's lines without blanks and comments, trimmed.
fn template_lines() -> Vec<String> {
    repo_file(RELEASE_TEMPLATE)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// The text under the first heading of `doc` that holds `title`, up to the next
/// heading of its level or a higher one. A `#` line inside a fence is no heading.
pub(super) fn section_of(doc: &str, title: &str) -> String {
    let (mut in_fence, mut level, mut section) = (false, 0, String::new());
    for line in doc.lines() {
        in_fence ^= line.starts_with("```");
        let hashes = line.chars().take_while(|c| *c == '#').count();
        let is_heading = !in_fence && hashes > 0 && line[hashes..].starts_with(' ');
        if is_heading && level > 0 && hashes <= level {
            break;
        }
        if is_heading && level == 0 && line.contains(title) {
            level = hashes;
        }
        if level > 0 {
            section.push_str(line);
            section.push('\n');
        }
    }
    assert!(
        !section.is_empty(),
        "no section whose heading holds {title}"
    );
    section
}

#[then(
    regex = r#"^\.github/workflow-templates/lvpm-release\.yml runs on pushed tags with "([^"]+)"$"#
)]
async fn template_runs_on_tags(_: &mut CliWorld, permission: String) {
    let lines = template_lines();
    assert!(
        lines
            .windows(3)
            .any(|w| w[0] == "on:" && w[1] == "push:" && w[2].starts_with("tags:")),
        "{RELEASE_TEMPLATE} does not run on pushed tags"
    );
    assert!(
        lines.contains(&permission),
        "{RELEASE_TEMPLATE} has no `{permission}`"
    );
}

#[then(regex = r"^it pins LVPM_VERSION to a version matching .+$")]
async fn template_pins_lvpm(_: &mut CliWorld) {
    let lines = template_lines();
    let pin = lines
        .iter()
        .find_map(|line| line.strip_prefix("LVPM_VERSION:"))
        .expect("the template has no LVPM_VERSION");
    // release-please's marker comment may follow the value.
    let pin = pin.split(" #").next().unwrap_or(pin);
    let version = pin.trim().trim_matches(['"', '\'']);
    let parts: Vec<_> = version.split('.').collect();
    assert!(
        parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
        "LVPM_VERSION {version:?} is not <major>.<minor>.<patch>"
    );
}

#[then(regex = r#"^it uploads with "([^"]+)" and "([^"]+)"$"#)]
async fn template_uploads(_: &mut CliWorld, command: String, flag: String) {
    assert!(
        template_lines()
            .iter()
            .any(|line| line.contains(&command) && line.contains(&flag)),
        "no line of {RELEASE_TEMPLATE} runs `{command}` with `{flag}`"
    );
}

#[then(regex = r#"^the release template's job grants "([^"]+)" and "([^"]+)"$"#)]
async fn template_grants(_: &mut CliWorld, a: String, b: String) {
    let lines = template_lines();
    let jobs = lines
        .iter()
        .position(|line| line == "jobs:")
        .expect("the template has no jobs");
    let block = jobs
        + lines[jobs..]
            .iter()
            .position(|line| line == "permissions:")
            .expect("the template's job has no permissions block");
    // The lines are trimmed, so the block is the `name: level` lines after it.
    let granted: Vec<&String> = lines[block + 1..]
        .iter()
        .take_while(|line| {
            line.ends_with(": read") || line.ends_with(": write") || line.ends_with(": none")
        })
        .collect();
    for permission in [a, b] {
        assert!(
            granted.contains(&&permission),
            "the job's permissions in {RELEASE_TEMPLATE} do not grant `{permission}`"
        );
    }
}

#[then(regex = r#"^the release template runs "([^"]+)" with subject-path "([^"]+)"$"#)]
async fn template_attests(world: &mut CliWorld, action: String, subject: String) {
    let lines = template_lines();
    let step = lines
        .iter()
        .position(|line| *line == format!("uses: {action}") || *line == format!("- uses: {action}"))
        .unwrap_or_else(|| panic!("{RELEASE_TEMPLATE} runs no `{action}`"));
    assert!(
        lines[step + 1..].iter().take(2).eq([
            "with:".to_string(),
            format!("subject-path: {subject}")
        ]
        .iter()),
        "`{action}` in {RELEASE_TEMPLATE} has no `with:` `subject-path: {subject}`"
    );
    world.docs.attest_step = step;
}

#[then(regex = r#"^that step comes before the step that runs "([^"]+)"$"#)]
async fn attest_precedes(world: &mut CliWorld, command: String) {
    let upload = template_lines()
        .iter()
        .position(|line| line.contains(&command))
        .unwrap_or_else(|| panic!("no line of {RELEASE_TEMPLATE} runs `{command}`"));
    assert!(
        world.docs.attest_step < upload,
        "the attest step does not come before the step that runs `{command}`"
    );
}

#[then(regex = r#"^docs/manifest\.md shows a dependency line with "([^"]+)" and "([^"]+)"$"#)]
async fn manifest_shows_a_table_line(_: &mut CliWorld, a: String, b: String) {
    let manifest = repo_file("docs/manifest.md");
    assert!(
        manifest.lines().any(|line| line.contains("= {")
            && line.contains(&format!("{a} ="))
            && line.contains(&format!("{b} ="))),
        "docs/manifest.md shows no dependency line `name = {{ {a} = ..., {b} = ... }}`"
    );
}

#[then(regex = r#"^docs/manifest\.md names "([^"]+)" and "([^"]+)" as refusals$"#)]
async fn manifest_names_refusals(_: &mut CliWorld, a: String, b: String) {
    let section = section_of(&repo_file("docs/manifest.md"), "GitHub");
    for refusal in [a, b] {
        assert!(
            section.contains(&refusal),
            "the GitHub section of docs/manifest.md does not name {refusal}"
        );
    }
}

#[then("docs/manifest.md says the version comes from the file name, not the tag")]
async fn manifest_says_file_name_not_tag(_: &mut CliWorld) {
    let section = section_of(&repo_file("docs/manifest.md"), "GitHub");
    let flat = section.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("version comes from the file name, not the tag"),
        "the GitHub section of docs/manifest.md does not say so"
    );
}

#[then(regex = r#"^docs/usage\.md names ("[^"]+"(?:, "[^"]+")* and "[^"]+")$"#)]
async fn usage_names_github_terms(_: &mut CliWorld, quoted: String) {
    let section = section_of(&repo_file("docs/usage.md"), "GitHub");
    for term in quoted.split('"').skip(1).step_by(2) {
        assert!(
            section.contains(term),
            "the GitHub section of docs/usage.md does not name {term}"
        );
    }
}

#[then(
    regex = r#"^PROVENANCE\.md has a section titled "([^"]+)" that names LabVIEW 2026 and the fixture set$"#
)]
async fn provenance_names_the_fixtures(_: &mut CliWorld, title: String) {
    let section = section_of(&repo_file("PROVENANCE.md"), &title);
    for wanted in ["LabVIEW 2026", "tests/fixtures/check/"] {
        assert!(
            section.contains(wanted),
            "the {title} section does not name {wanted}"
        );
    }
}

#[then(regex = r#"^docs/usage\.md has a line starting "([^"]+)"$"#)]
async fn usage_has_a_line_starting(_: &mut CliWorld, start: String) {
    let guide = repo_file("docs/usage.md");
    assert!(
        guide.lines().any(|line| line.starts_with(&start)),
        "no line of docs/usage.md starts with {start:?}"
    );
}

#[then(regex = r#"^docs/usage\.md contains "([^"]+)", "([^"]+)", "([^"]+)", and "([^"]+)"$"#)]
async fn usage_describes_the_build_check(
    _: &mut CliWorld,
    checks: String,
    needs: String,
    counted: String,
    flag: String,
) {
    let section = section_of(&repo_file("docs/usage.md"), "Building a package");
    // Prose wraps: compare with every run of whitespace as one space.
    let section = section.split_whitespace().collect::<Vec<_>>().join(" ");
    for wanted in [checks, needs, counted, flag] {
        assert!(
            section.contains(&wanted),
            "the Building a package section of docs/usage.md does not say {wanted:?}"
        );
    }
}

#[then(regex = r#"^the release template runs "([^"]+)" after printing "([^"]+)"$"#)]
async fn template_builds_unchecked(_: &mut CliWorld, command: String, warning: String) {
    let lines = template_lines();
    let warned = lines
        .iter()
        .position(|line| line.contains(&warning))
        .unwrap_or_else(|| panic!("{RELEASE_TEMPLATE} prints no `{warning}`"));
    let built = lines
        .iter()
        .position(|line| *line == command)
        .unwrap_or_else(|| panic!("{RELEASE_TEMPLATE} has no line `{command}`"));
    assert!(warned < built, "the warning comes after `{command}`");
}

#[then(regex = r#"^no line of the release template is "([^"]+)"$"#)]
async fn template_has_no_line(_: &mut CliWorld, command: String) {
    assert!(
        !template_lines().contains(&command),
        "{RELEASE_TEMPLATE} has a line `{command}`"
    );
}

// ---- the OCI template and docs (S7b) ----

/// The steps of the workflow `text` whose `uses:` is `action` (at any version),
/// comments left out, each as its trimmed lines. A step is a `- ` item and
/// holds the lines indented below it.
fn steps_using(text: &str, action: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = (text.lines())
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let uses = format!("uses: {action}");
    let mut found = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with("- ") {
            continue;
        }
        let end = (lines[at + 1..].iter())
            .position(|next| indent(next) <= indent(line))
            .map_or(lines.len(), |n| at + 1 + n);
        let step: Vec<String> = (lines[at..end].iter())
            .map(|line| line.trim().trim_start_matches("- ").to_string())
            .collect();
        if step.iter().any(|line| line.starts_with(&uses)) {
            found.push(step);
        }
    }
    found
}

#[when(regex = r#"^I read "([^"]+)"$"#)]
async fn read_a_file(world: &mut CliWorld, path: String) {
    let text = repo_file(&path);
    world.docs.read = (path, text);
}

#[then(regex = r#"^it contains "([^"]+)" and "([^"]+)"$"#)]
async fn it_contains(world: &mut CliWorld, a: String, b: String) {
    let (path, text) = &world.docs.read;
    // Prose wraps: compare with every run of whitespace as one space.
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for wanted in [a, b] {
        assert!(text.contains(&wanted), "{path} does not contain {wanted:?}");
    }
}

#[then(regex = r#"^its "([^"]+)" section contains "([^"]+)" and "([^"]+)"$"#)]
async fn its_section_contains(world: &mut CliWorld, title: String, a: String, b: String) {
    let (path, text) = &world.docs.read;
    // Prose wraps, as in "it contains".
    let section = section_of(text, &title);
    let section = section.split_whitespace().collect::<Vec<_>>().join(" ");
    for wanted in [a, b] {
        assert!(
            section.contains(&wanted),
            "the {title:?} section of {path} does not contain {wanted:?}"
        );
    }
}

#[then(regex = r#"^its attest step uses "([^"]+)"$"#)]
async fn its_attest_step_uses(world: &mut CliWorld, action: String) {
    let (path, text) = &world.docs.read;
    let steps = steps_using(text, &action);
    assert!(!steps.is_empty(), "{path} has no step that uses {action}");
    world.docs.steps_using = steps;
}

/// An OCI attestation signs the OCI manifest digest, which `lvpm publish`
/// prints, so `subject-digest` must come from the publish step's output.
#[then(regex = r#"^that step's "with" has "([^"]+)", "([^"]+)" and "([^"]+)"$"#)]
async fn that_steps_with_has(world: &mut CliWorld, a: String, b: String, c: String) {
    let wanted = [a, b, c];
    let holds = |step: &Vec<String>, item: &String| {
        let value = |key: &str| {
            step.iter()
                .find_map(|line| line.strip_prefix(&format!("{key}:")))
        };
        match item.contains(':') {
            true => step.contains(item),
            false if item == "subject-digest" => {
                value(item).is_some_and(|v| v.contains("steps.") && v.contains(".outputs."))
            }
            false => value(item).is_some(),
        }
    };
    let steps = &world.docs.steps_using;
    assert!(
        steps
            .iter()
            .any(|step| wanted.iter().all(|item| holds(step, item))),
        "no attest step has {wanted:?} (subject-digest from a step's output): {steps:?}"
    );
}

#[then(regex = r#"^a job runs "([^"]+)"$"#)]
async fn a_job_runs(world: &mut CliWorld, command: String) {
    let (path, text) = &world.docs.read;
    let jobs = text.lines().skip_while(|line| line.trim_end() != "jobs:");
    assert!(
        jobs.filter(|line| !line.trim_start().starts_with('#'))
            .any(|line| line.contains(&command)),
        "no job of {path} runs {command}"
    );
}
