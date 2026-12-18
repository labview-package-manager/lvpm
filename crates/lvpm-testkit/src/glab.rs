//! The fake of `glab config get token --host <host>`, GitLab's CLI giving the
//! token it keeps for a host.
//!
//! As [`gh`](super::gh) does, the running test program is the fake: [`install`]
//! links it into a directory as `glab`, with a JSON file of the token it holds
//! for each host, and a test program that calls [`run_if_glab`] first thing in
//! its `main` turns into glab when started under that name. Each run adds its
//! arguments to a log beside it.

use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

fn program_name() -> String {
    format!("glab{}", std::env::consts::EXE_SUFFIX)
}

fn tokens_file(program: &Path) -> PathBuf {
    program.with_extension("json")
}

fn runs_file(program: &Path) -> PathBuf {
    program.with_extension("runs")
}

/// Make `glab` in `dir` hold `tokens`, `(host, token)` pairs: the host as
/// glab names it, `host[:port]`.
pub fn install(dir: &Path, tokens: &[(&str, &str)]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let program = dir.join(program_name());
    let me = std::env::current_exe()?;
    std::fs::remove_file(&program).ok();
    std::fs::hard_link(&me, &program).or_else(|_| std::fs::copy(&me, &program).map(drop))?;
    let map: Map<String, Value> = (tokens.iter())
        .map(|(host, token)| (host.to_string(), Value::String(token.to_string())))
        .collect();
    std::fs::write(tokens_file(&program), Value::Object(map).to_string())?;
    std::fs::remove_file(runs_file(&program)).ok();
    Ok(program)
}

/// The arguments of each run of the `glab` in `dir`, in order.
pub fn runs(dir: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(runs_file(&dir.join(program_name())));
    (text.unwrap_or_default().lines())
        .map(|line| serde_json::from_str(line).expect("a line of the glab log is JSON"))
        .collect()
}

/// When this program was started as `glab`, act as the fake and exit:
/// `config get token --host <host>` prints the token held for that host, or
/// nothing, as glab does for a host it has no login for.
pub fn run_if_glab() {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    if program.file_stem().and_then(|stem| stem.to_str()) != Some("glab") {
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(runs_file(&program))
    {
        writeln!(log, "{}", Value::from(args.clone())).ok();
    }
    let tokens: Map<String, Value> = std::fs::read_to_string(tokens_file(&program))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let host = match args.as_slice() {
        [config, get, token, flag, host]
            if config == "config" && get == "get" && token == "token" && flag == "--host" =>
        {
            host
        }
        _ => {
            eprintln!("this glab only answers `config get token --host <host>`");
            std::process::exit(2);
        }
    };
    if let Some(token) = tokens.get(host).and_then(Value::as_str) {
        println!("{token}");
    }
    std::process::exit(0);
}
