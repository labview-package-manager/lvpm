//! Steps that match a regular expression against what the last command
//! printed, stdout and stderr together.

use crate::CliWorld;
use cucumber::then;

fn output_text(world: &CliWorld) -> String {
    let out = world.last_output.as_ref().expect("a command was run");
    format!("{}\n{}", out.stdout, out.stderr)
}

#[then(regex = r#"^the command's output matches "(.+)"$"#)]
async fn output_matches(world: &mut CliWorld, pattern: String) {
    let text = output_text(world);
    let re = regex::Regex::new(&pattern).expect("a valid pattern");
    assert!(re.is_match(&text), "no match for /{pattern}/ in:\n{text}");
}

#[then(regex = r#"^the command's output does not match "(.+)"$"#)]
async fn output_does_not_match(world: &mut CliWorld, pattern: String) {
    let text = output_text(world);
    let re = regex::Regex::new(&pattern).expect("a valid pattern");
    assert!(!re.is_match(&text), "/{pattern}/ matches in:\n{text}");
}
