//! Git Credential Manager (and any other git credential helper): signing in with the
//! browser, as git itself does on `push`, and reusing the accounts it already keeps.
//!
//! Pulpo does not copy these tokens: it asks the helper each time (`git credential
//! fill`), so the helper keeps renewing them (GitLab's expire in two hours).

use std::io::Write;
use std::process::{Command, Stdio};

fn git() -> Command {
    let mut command = Command::new("git");
    command.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    command
}

fn run(mut command: Command, input: Option<&str>) -> Result<String, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = command
        .spawn()
        .map_err(|e| format!("git is not available: {e}"))?;
    if let Some(input) = input {
        child
            .stdin
            .take()
            .ok_or("git: no stdin")?
            .write_all(input.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if err.is_empty() {
            "git credential failed".into()
        } else {
            err
        })
    }
}

/// The Git Credential Manager's version, if it is installed.
pub fn manager_version() -> Option<String> {
    let mut command = git();
    command.args(["credential-manager", "--version"]);
    run(command, None)
        .ok()
        .map(|v| v.trim().split('+').next().unwrap_or("").to_string())
        .filter(|v| !v.is_empty())
}

fn url_args(host: &str) -> Vec<String> {
    if host == "github.com" {
        Vec::new()
    } else {
        vec!["--url".into(), format!("https://{host}")]
    }
}

/// GitHub accounts the Credential Manager keeps for `host`.
pub fn github_accounts(host: &str) -> Vec<String> {
    let mut command = git();
    command
        .args(["credential-manager", "github", "list"])
        .args(url_args(host))
        .env("GCM_INTERACTIVE", "never");
    run(command, None)
        .map(|out| {
            out.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Signs in to GitHub with the browser through the Credential Manager, which keeps the
/// account. Waits until the person finishes (or closes) the sign-in.
pub fn github_login(host: &str, username: Option<&str>) -> Result<(), String> {
    let mut command = git();
    command
        .args(["credential-manager", "github", "login", "--browser"])
        .args(url_args(host));
    if let Some(user) = username.filter(|u| !u.trim().is_empty()) {
        command.args(["--username", user.trim()]);
    }
    run(command, None).map(|_| ())
}

fn request(host: &str, username: Option<&str>, password: Option<&str>) -> String {
    let mut text = format!("protocol=https\nhost={host}\n");
    if let Some(user) = username.filter(|u| !u.trim().is_empty()) {
        text.push_str(&format!("username={}\n", user.trim()));
    }
    if let Some(password) = password {
        text.push_str(&format!("password={password}\n"));
    }
    text.push('\n');
    text
}

/// Asks the credential helpers for `host` (and `username`). With `interactive`, the
/// Credential Manager may open its sign-in; without it, only what it already keeps.
/// Returns the user name and the token.
pub fn fill(
    host: &str,
    username: Option<&str>,
    interactive: bool,
) -> Result<(String, String), String> {
    fill_with(host, username, interactive, &[])
}

pub(crate) fn fill_with(
    host: &str,
    username: Option<&str>,
    interactive: bool,
    config: &[String],
) -> Result<(String, String), String> {
    let mut command = git();
    command.args(config).args(["credential", "fill"]);
    if !interactive {
        command.env("GCM_INTERACTIVE", "never");
    }
    let out = run(command, Some(&request(host, username, None)))
        .map_err(|e| format!("no credentials for {host}: {e}"))?;
    let value = |key: &str| {
        out.lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")))
            .unwrap_or("")
            .to_string()
    };
    let (user, password) = (value("username"), value("password"));
    if password.is_empty() {
        return Err(format!("no credentials for {host}"));
    }
    Ok((user, password))
}

/// Tells the helpers these credentials worked, so the Credential Manager keeps them.
pub fn approve(host: &str, username: &str, token: &str) -> Result<(), String> {
    approve_with(host, username, token, &[])
}

pub(crate) fn approve_with(
    host: &str,
    username: &str,
    token: &str,
    config: &[String],
) -> Result<(), String> {
    let mut command = git();
    command.args(config).args(["credential", "approve"]);
    run(command, Some(&request(host, Some(username), Some(token)))).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_go_through_the_helpers_and_are_kept_by_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        // Only a plain-file helper: no Credential Manager in tests.
        let config = vec![
            "-c".to_string(),
            "credential.helper=".to_string(),
            "-c".to_string(),
            format!(
                "credential.helper=store --file={}",
                store.to_string_lossy().replace('\\', "/")
            ),
        ];
        assert!(fill_with("git.example.com", Some("ana"), false, &config).is_err());
        approve_with("git.example.com", "ana", "tok-1", &config).unwrap();
        approve_with("git.example.com", "ana-company", "tok-2", &config).unwrap();
        assert_eq!(
            fill_with("git.example.com", Some("ana-company"), false, &config).unwrap(),
            ("ana-company".to_string(), "tok-2".to_string())
        );
        assert_eq!(
            fill_with("git.example.com", Some("ana"), false, &config)
                .unwrap()
                .1,
            "tok-1"
        );
    }
}
