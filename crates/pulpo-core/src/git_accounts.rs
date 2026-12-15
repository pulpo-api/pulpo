//! Git accounts: several on GitHub, GitLab, Bitbucket or a company's own server, and
//! which one each collection uses for pull, push and commit.
//!
//! The list is the person's (their config folder); tokens go to the keychain; the account
//! of each collection is personal too (`.pulpo/git.json`, never in git). Git runs with
//! the account only for that one command: Pulpo never touches the global git config, the
//! credential manager or SSH aliases.

use crate::local::{ensure_local_dir, LOCAL_DIR};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ACCOUNTS_FILE: &str = "git-accounts.json";

/// The desktop app's config folder (its bundle id), so the CLI sees the same accounts:
/// `%APPDATA%\\io.github.pulpo-api`, `~/Library/Application Support/io.github.pulpo-api`
/// or `$XDG_CONFIG_HOME/io.github.pulpo-api` (`~/.config/…`).
pub fn app_config_dir() -> Option<PathBuf> {
    const ID: &str = "io.github.pulpo-api";
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("APPDATA").map(|d| d.join(ID))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support").join(ID))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".config")))
            .map(|d| d.join(ID))
    }
}
const WORKSPACE_FILE: &str = "git.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitProvider {
    Github,
    Gitlab,
    Bitbucket,
    /// Gitea or Forgejo.
    Gitea,
}

/// Where an account's token lives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenSource {
    /// Pasted into Pulpo, kept in the OS keychain (`token_key`).
    #[default]
    Keychain,
    /// Signed in with the browser through Git Credential Manager, which keeps (and
    /// renews) it; Pulpo asks it each time.
    CredentialManager,
    /// Signed in with a code (OAuth device flow): the token pair is in the keychain as
    /// JSON and renewed before it expires.
    #[serde(rename = "oauth")]
    OAuth,
}

fn is_keychain(source: &TokenSource) -> bool {
    *source == TokenSource::Keychain
}

/// One of the person's git accounts. Its token is in the keychain (`token_key`) or in
/// Git Credential Manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitAccount {
    pub id: String,
    pub provider: GitProvider,
    /// `github.com`, `gitlab.com`, `bitbucket.org` or the company's server.
    pub host: String,
    /// The user name on that host.
    pub login: String,
    /// For commits made with this account.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
    /// The user name git sends with the token (Bitbucket's differs from the login).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub git_username: String,
    #[serde(default, skip_serializing_if = "is_keychain")]
    pub source: TokenSource,
}

impl GitAccount {
    /// The user name git and the credential helpers know the account by.
    pub fn git_user(&self) -> &str {
        if self.git_username.trim().is_empty() {
            &self.login
        } else {
            self.git_username.trim()
        }
    }

    pub fn token_key(&self) -> String {
        token_key(&self.id)
    }

    /// "ahrodriguez1163 · GitHub" or "ana · git.company.com".
    pub fn label(&self) -> String {
        format!("{} · {}", self.login, self.host)
    }

    fn api_base(&self) -> String {
        #[cfg(test)]
        if let Some(base) = tests::TEST_BASE.with(|b| b.borrow().clone()) {
            return base;
        }
        api_base(self.provider, &self.host)
    }
}

/// Changes the name and e-mail an account commits with (GitHub gives a no-reply or a
/// "+alias" address; many people commit with their work e-mail).
pub fn set_identity(
    accounts: &mut [GitAccount],
    id: &str,
    name: &str,
    email: &str,
) -> Result<GitAccount, String> {
    let (name, email) = (name.trim(), email.trim());
    if name.is_empty() {
        return Err("write the name for commits".into());
    }
    if !email.is_empty() && (!email.contains('@') || email.contains(char::is_whitespace)) {
        return Err(format!("`{email}` is not an e-mail address"));
    }
    let account = accounts
        .iter_mut()
        .find(|a| a.id == id)
        .ok_or("that git account no longer exists")?;
    account.name = name.to_string();
    account.email = email.to_string();
    Ok(account.clone())
}

pub fn token_key(id: &str) -> String {
    format!("git-token:{id}")
}

/// A new account id.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn io_error(path: &Path, err: std::io::Error) -> String {
    format!("{}: {err}", path.display())
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AccountsFile {
    version: u32,
    accounts: Vec<GitAccount>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct WorkspaceFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
}

pub fn load(config_dir: &Path) -> Vec<GitAccount> {
    fs::read_to_string(config_dir.join(ACCOUNTS_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<AccountsFile>(&text).ok())
        .map(|f| f.accounts)
        .unwrap_or_default()
}

pub fn save(config_dir: &Path, accounts: &[GitAccount]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    if accounts
        .iter()
        .any(|a| a.id.trim().is_empty() || !seen.insert(a.id.as_str()))
    {
        return Err("git account ids must be unique".into());
    }
    fs::create_dir_all(config_dir).map_err(|e| io_error(config_dir, e))?;
    let path = config_dir.join(ACCOUNTS_FILE);
    let text = serde_json::to_string_pretty(&AccountsFile {
        version: 1,
        accounts: accounts.to_vec(),
    })
    .map_err(|e| e.to_string())?;
    fs::write(&path, text + "\n").map_err(|e| io_error(&path, e))
}

fn workspace_path(root: &Path) -> PathBuf {
    root.join(LOCAL_DIR).join(WORKSPACE_FILE)
}

/// The account this collection uses; `None`: git's own credentials, as before.
pub fn for_workspace(root: &Path) -> Option<String> {
    fs::read_to_string(workspace_path(root))
        .ok()
        .and_then(|text| serde_json::from_str::<WorkspaceFile>(&text).ok())
        .and_then(|f| f.account)
        .filter(|id| !id.trim().is_empty())
}

pub fn set_for_workspace(root: &Path, id: Option<&str>) -> Result<(), String> {
    ensure_local_dir(root).map_err(|e| e.to_string())?;
    let path = workspace_path(root);
    let text = serde_json::to_string_pretty(&WorkspaceFile {
        account: id.map(str::to_string).filter(|v| !v.trim().is_empty()),
    })
    .map_err(|e| e.to_string())?;
    fs::write(&path, text + "\n").map_err(|e| io_error(&path, e))
}

/// The default host of each provider.
pub fn default_host(provider: GitProvider) -> &'static str {
    match provider {
        GitProvider::Github => "github.com",
        GitProvider::Gitlab => "gitlab.com",
        GitProvider::Bitbucket => "bitbucket.org",
        GitProvider::Gitea => "",
    }
}

/// `github.com/`, `https://GitHub.com` → `github.com`.
pub fn clean_host(host: &str) -> String {
    let h = host.trim().trim_end_matches('/');
    let h = h
        .strip_prefix("https://")
        .or_else(|| h.strip_prefix("http://"))
        .unwrap_or(h);
    h.split('/').next().unwrap_or("").to_ascii_lowercase()
}

pub fn api_base(provider: GitProvider, host: &str) -> String {
    let host = clean_host(host);
    match provider {
        GitProvider::Github if host == "github.com" => "https://api.github.com".into(),
        GitProvider::Github => format!("https://{host}/api/v3"),
        GitProvider::Gitlab => format!("https://{host}/api/v4"),
        GitProvider::Bitbucket if host == "bitbucket.org" => "https://api.bitbucket.org/2.0".into(),
        GitProvider::Bitbucket => format!("https://{host}/rest/api/1.0"),
        GitProvider::Gitea => format!("https://{host}/api/v1"),
    }
}

// ------------------------------------------------------------------ remotes

/// Where a remote points: `git@github.com:ana/api.git`, `ssh://git@host:22/ana/api`,
/// `https://github.com/ana/api.git` or an SSH alias (`git@github-work:ana/api.git`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub host: String,
    /// `ana/api` (GitLab groups can nest: `team/sub/api`).
    pub path: String,
    pub https: bool,
}

pub fn parse_remote(url: &str) -> Option<Remote> {
    let url = url.trim();
    let (host, path, https) = if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
        let (host, path) = rest.split_once('/')?;
        (host.to_string(), path.to_string(), true)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
        let (host, path) = rest.split_once('/')?;
        (
            host.split(':').next().unwrap_or(host).to_string(),
            path.to_string(),
            false,
        )
    } else {
        // scp-like: user@host:path
        let rest = url.split_once('@').map(|(_, r)| r).unwrap_or(url);
        let (host, path) = rest.split_once(':')?;
        if host.contains('/') || host.len() < 2 {
            return None;
        }
        (host.to_string(), path.to_string(), false)
    };
    let path = path.trim_matches('/').trim_end_matches(".git").to_string();
    if host.is_empty() || !path.contains('/') {
        return None;
    }
    Some(Remote {
        host: host.to_ascii_lowercase(),
        path,
        https,
    })
}

impl Remote {
    /// The HTTPS address of this repository on the account's host.
    pub fn https_url(&self, account_host: &str) -> String {
        format!("https://{}/{}.git", clean_host(account_host), self.path)
    }

    /// Whether `account` can be the one for this remote: same host, or an SSH alias of it
    /// (`github-work` for `github.com`).
    pub fn matches(&self, account: &GitAccount) -> bool {
        let host = clean_host(&account.host);
        if self.host == host {
            return true;
        }
        if self.https {
            return false;
        }
        let stem = host.split('.').next().unwrap_or(&host);
        self.host.starts_with(stem)
    }
}

// ------------------------------------------------------------------ git with an account

/// What git needs to act as an account for one command.
#[derive(Debug, Clone)]
pub struct GitAuth {
    pub username: String,
    pub token: String,
    pub host: String,
    pub name: String,
    pub email: String,
    /// The token is the Credential Manager's: git asks it, for this user name.
    pub system: bool,
}

impl GitAuth {
    pub fn new(account: &GitAccount, token: String) -> Self {
        GitAuth {
            username: account.git_user().to_string(),
            token,
            host: clean_host(&account.host),
            name: account.name.clone(),
            email: account.email.clone(),
            system: account.source == TokenSource::CredentialManager,
        }
    }

    /// `-c` options and environment for one git command. The token goes in the
    /// environment (never in the arguments, which other programs can list); other
    /// credential helpers are turned off; an SSH remote is rewritten to HTTPS.
    pub fn git_config(&self, remote_url: Option<&str>) -> (Vec<String>, Vec<(String, String)>) {
        let rewrite = |args: &mut Vec<String>| {
            if let Some(url) = remote_url {
                if let Some(remote) = parse_remote(url).filter(|r| !r.https) {
                    args.push("-c".into());
                    args.push(format!(
                        "url.{}.insteadOf={}",
                        remote.https_url(&self.host),
                        url.trim()
                    ));
                }
            }
        };
        if self.system {
            // The Credential Manager answers, for this account's user name.
            let mut args = vec![
                "-c".to_string(),
                format!(
                    "credential.https://{}.username={}",
                    self.host, self.username
                ),
            ];
            rewrite(&mut args);
            return (args, Vec::new());
        }
        let mut args = vec![
            "-c".to_string(),
            "credential.helper=".to_string(),
            "-c".to_string(),
            "credential.helper=!f() { echo \"username=$PULPO_GIT_USERNAME\"; echo \"password=$PULPO_GIT_TOKEN\"; }; f".to_string(),
            "-c".to_string(),
            "credential.interactive=false".to_string(),
        ];
        if let Some(url) = remote_url {
            if let Some(remote) = parse_remote(url).filter(|r| !r.https) {
                args.push("-c".into());
                args.push(format!(
                    "url.{}.insteadOf={}",
                    remote.https_url(&self.host),
                    url.trim()
                ));
            }
        }
        let env = vec![
            ("PULPO_GIT_USERNAME".to_string(), self.username.clone()),
            ("PULPO_GIT_TOKEN".to_string(), self.token.clone()),
            ("GCM_INTERACTIVE".to_string(), "never".to_string()),
        ];
        (args, env)
    }

    /// `-c user.name=… -c user.email=…` for commits made with this account.
    pub fn identity_config(&self) -> Vec<String> {
        let mut args = Vec::new();
        if !self.name.trim().is_empty() {
            args.push("-c".into());
            args.push(format!("user.name={}", self.name.trim()));
        }
        if !self.email.trim().is_empty() {
            args.push("-c".into());
            args.push(format!("user.email={}", self.email.trim()));
        }
        args
    }
}

// ------------------------------------------------------------------ the provider's API

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(crate::http::USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
}

struct Api<'a> {
    provider: GitProvider,
    base: String,
    token: &'a str,
    /// Bitbucket Cloud's API wants the Atlassian e-mail with the token.
    basic_user: Option<String>,
}

impl Api<'_> {
    fn for_account<'a>(account: &GitAccount, token: &'a str) -> Api<'a> {
        Api {
            provider: account.provider,
            base: account.api_base(),
            token,
            // Bitbucket's API tokens go with the Atlassian e-mail; its OAuth tokens (from
            // the Credential Manager) as Bearer.
            basic_user: (account.provider == GitProvider::Bitbucket
                && account.source == TokenSource::Keychain)
                .then(|| account.email.clone()),
        }
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, String> {
        let url = format!("{}{}", self.base, path);
        let builder = client()?.request(method, url);
        Ok(match (&self.basic_user, self.provider) {
            (Some(user), _) => builder.basic_auth(user, Some(self.token)),
            (None, GitProvider::Gitea) => {
                builder.header("authorization", format!("token {}", self.token))
            }
            _ => builder.bearer_auth(self.token),
        }
        .header("accept", "application/json"))
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let response = self
            .request(reqwest::Method::POST, path)?
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| format!("could not reach {}: {e}", self.base))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(api_error(status.as_u16(), &text));
        }
        serde_json::from_str(&text)
            .map_err(|e| format!("unexpected answer from {}: {e}", self.base))
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        let response = self
            .request(reqwest::Method::GET, path)?
            .send()
            .await
            .map_err(|e| format!("could not reach {}: {e}", self.base))?;
        let status = response.status();
        let text = response.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(api_error(status.as_u16(), &text));
        }
        serde_json::from_str(&text)
            .map_err(|e| format!("unexpected answer from {}: {e}", self.base))
    }
}

fn api_error(status: u16, body: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.pointer("/error/message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    match status {
        401 => "the token was not accepted (401): check it and its expiry".into(),
        403 => format!("the token lacks permission (403) {detail}")
            .trim()
            .to_string(),
        _ => format!("the server answered {status} {detail}")
            .trim()
            .to_string(),
    }
}

/// Who the token belongs to: fills login, name and e-mail of a new account.
pub async fn identify(mut account: GitAccount, token: &str) -> Result<GitAccount, String> {
    if token.trim().is_empty() {
        return Err("paste the token".into());
    }
    account.host = clean_host(&account.host);
    if account.host.is_empty() {
        return Err("write the server's address".into());
    }
    let api = Api::for_account(&account, token.trim());
    let me = match account.provider {
        GitProvider::Bitbucket if account.host == "bitbucket.org" => api.get("/user").await?,
        GitProvider::Bitbucket => return Err("Bitbucket Server: not supported yet".into()),
        _ => api.get("/user").await?,
    };
    let text = |key: &str| {
        me.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    match account.provider {
        GitProvider::Github => {
            account.login = text("login");
            account.name = if text("name").is_empty() {
                account.login.clone()
            } else {
                text("name")
            };
            account.email = text("email");
            if account.email.is_empty() {
                // Private e-mail: the address GitHub gives for commits.
                let id = me.get("id").and_then(Value::as_u64).unwrap_or(0);
                account.email = format!("{id}+{}@users.noreply.{}", account.login, account.host);
            }
        }
        GitProvider::Gitlab => {
            account.login = text("username");
            account.name = text("name");
            account.email = [text("commit_email"), text("public_email"), text("email")]
                .into_iter()
                .find(|e| !e.is_empty())
                .unwrap_or_default();
        }
        GitProvider::Gitea => {
            account.login = text("login");
            account.name = if text("full_name").is_empty() {
                account.login.clone()
            } else {
                text("full_name")
            };
            account.email = text("email");
        }
        GitProvider::Bitbucket => {
            account.login = text("username");
            account.name = text("display_name");
        }
    }
    if account.login.is_empty() {
        return Err("the server did not say whose token this is".into());
    }
    Ok(account)
}

/// Whether the account can push to the repository (`None`: the provider did not say).
pub async fn can_push(
    account: &GitAccount,
    token: &str,
    remote: &Remote,
) -> Result<Option<bool>, String> {
    let api = Api::for_account(account, token);
    let encoded = remote.path.replace('/', "%2F");
    match account.provider {
        GitProvider::Github | GitProvider::Gitea => {
            let repo = api.get(&format!("/repos/{}", remote.path)).await?;
            Ok(repo.pointer("/permissions/push").and_then(Value::as_bool))
        }
        GitProvider::Gitlab => {
            let project = api.get(&format!("/projects/{encoded}")).await?;
            let level = [
                "/permissions/project_access/access_level",
                "/permissions/group_access/access_level",
            ]
            .iter()
            .filter_map(|p| project.pointer(p).and_then(Value::as_u64))
            .max();
            Ok(level.map(|l| l >= 30))
        }
        GitProvider::Bitbucket => Ok(None),
    }
}

/// A repository shared with the account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedRepo {
    /// `ana/api`.
    pub full_name: String,
    pub clone_url: String,
    pub private: bool,
    pub can_push: Option<bool>,
    pub updated: String,
}

/// A pending invitation to collaborate (GitHub).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
    pub id: u64,
    pub full_name: String,
    pub inviter: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shared {
    pub invitations: Vec<Invitation>,
    pub repos: Vec<SharedRepo>,
}

fn str_at(v: &Value, pointer: &str) -> String {
    v.pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Invitations and the repositories where the account collaborates (not its own).
pub async fn shared(account: &GitAccount, token: &str) -> Result<Shared, String> {
    let api = Api::for_account(account, token);
    let mut out = Shared::default();
    match account.provider {
        GitProvider::Github => {
            let invitations = api.get("/user/repository_invitations?per_page=100").await?;
            for i in invitations.as_array().into_iter().flatten() {
                out.invitations.push(Invitation {
                    id: i.get("id").and_then(Value::as_u64).unwrap_or(0),
                    full_name: str_at(i, "/repository/full_name"),
                    inviter: str_at(i, "/inviter/login"),
                });
            }
            let repos = api
                .get("/user/repos?affiliation=collaborator,organization_member&sort=updated&per_page=100")
                .await?;
            for r in repos.as_array().into_iter().flatten() {
                out.repos.push(SharedRepo {
                    full_name: str_at(r, "/full_name"),
                    clone_url: str_at(r, "/clone_url"),
                    private: r.get("private").and_then(Value::as_bool).unwrap_or(false),
                    can_push: r.pointer("/permissions/push").and_then(Value::as_bool),
                    updated: str_at(r, "/updated_at"),
                });
            }
        }
        GitProvider::Gitlab => {
            let projects = api
                .get("/projects?membership=true&min_access_level=20&order_by=last_activity_at&per_page=100")
                .await?;
            for p in projects.as_array().into_iter().flatten() {
                if str_at(p, "/namespace/path") == account.login {
                    continue;
                }
                out.repos.push(SharedRepo {
                    full_name: str_at(p, "/path_with_namespace"),
                    clone_url: str_at(p, "/http_url_to_repo"),
                    private: str_at(p, "/visibility") != "public",
                    can_push: None,
                    updated: str_at(p, "/last_activity_at"),
                });
            }
        }
        GitProvider::Gitea => {
            let repos = api.get("/user/repos?limit=100").await?;
            for r in repos.as_array().into_iter().flatten() {
                if str_at(r, "/owner/login") == account.login {
                    continue;
                }
                out.repos.push(SharedRepo {
                    full_name: str_at(r, "/full_name"),
                    clone_url: str_at(r, "/clone_url"),
                    private: r.get("private").and_then(Value::as_bool).unwrap_or(false),
                    can_push: r.pointer("/permissions/push").and_then(Value::as_bool),
                    updated: str_at(r, "/updated_at"),
                });
            }
        }
        GitProvider::Bitbucket => {
            let page = api
                .get("/repositories?role=member&sort=-updated_on&pagelen=100")
                .await?;
            for r in page
                .get("values")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if str_at(r, "/owner/username") == account.login {
                    continue;
                }
                let clone_url = r
                    .pointer("/links/clone")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .find(|l| l.get("name").and_then(Value::as_str) == Some("https"))
                    .map(|l| str_at(l, "/href"))
                    .unwrap_or_default();
                let clone_url = match clone_url.split_once('@') {
                    Some((_, rest)) => format!("https://{rest}"),
                    None => clone_url,
                };
                out.repos.push(SharedRepo {
                    full_name: str_at(r, "/full_name"),
                    clone_url,
                    private: r
                        .get("is_private")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    can_push: None,
                    updated: str_at(r, "/updated_on"),
                });
            }
        }
    }
    Ok(out)
}

/// Where the account can create a repository: itself first, then its organizations
/// (GitHub, Gitea) or workspaces (Bitbucket). GitLab: the account only.
pub async fn owners(account: &GitAccount, token: &str) -> Result<Vec<String>, String> {
    let api = Api::for_account(account, token);
    let mut out = vec![account.login.clone()];
    let names = |list: Value, key: &str| -> Vec<String> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| o.get(key).and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    match account.provider {
        GitProvider::Github => {
            out.extend(names(api.get("/user/orgs?per_page=100").await?, "login"))
        }
        GitProvider::Gitea => out.extend(names(api.get("/user/orgs?limit=100").await?, "username")),
        GitProvider::Bitbucket => {
            out.clear();
            let page = api.get("/workspaces?role=member&pagelen=100").await?;
            out.extend(names(
                page.get("values").cloned().unwrap_or(Value::Null),
                "slug",
            ));
        }
        GitProvider::Gitlab => {}
    }
    out.dedup();
    Ok(out)
}

/// Creates an empty repository for `owner` (the account or one of its organizations).
pub async fn create_repo(
    account: &GitAccount,
    token: &str,
    owner: &str,
    name: &str,
    private: bool,
) -> Result<SharedRepo, String> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\', ' ']) {
        return Err("the repository name cannot be empty or have spaces or slashes".into());
    }
    let api = Api::for_account(account, token);
    let personal = owner.trim().is_empty() || owner == account.login;
    let (created, full_key, url_key) = match account.provider {
        GitProvider::Github | GitProvider::Gitea => {
            let path = if personal { "/user/repos".to_string() } else { format!("/orgs/{owner}/repos") };
            (api.post(&path, &serde_json::json!({ "name": name, "private": private })).await?, "/full_name", "/clone_url")
        }
        GitProvider::Gitlab => (
            api.post("/projects", &serde_json::json!({ "name": name, "path": name, "visibility": if private { "private" } else { "public" } })).await?,
            "/path_with_namespace",
            "/http_url_to_repo",
        ),
        GitProvider::Bitbucket => {
            let slug = name.to_ascii_lowercase();
            let created = api
                .post(&format!("/repositories/{owner}/{slug}"), &serde_json::json!({ "scm": "git", "is_private": private }))
                .await?;
            let url = created
                .pointer("/links/clone")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|l| l.get("name").and_then(Value::as_str) == Some("https"))
                .map(|l| str_at(l, "/href"))
                .unwrap_or_default();
            let url = match url.split_once('@') {
                Some((_, rest)) => format!("https://{rest}"),
                None => url,
            };
            return Ok(SharedRepo { full_name: str_at(&created, "/full_name"), clone_url: url, private, can_push: Some(true), updated: String::new() });
        }
    };
    Ok(SharedRepo {
        full_name: str_at(&created, full_key),
        clone_url: str_at(&created, url_key),
        private,
        can_push: Some(true),
        updated: String::new(),
    })
}

/// Accepts a GitHub invitation to collaborate.
pub async fn accept_invitation(account: &GitAccount, token: &str, id: u64) -> Result<(), String> {
    if account.provider != GitProvider::Github {
        return Err("only GitHub has invitations to accept".into());
    }
    let api = Api::for_account(account, token);
    let response = api
        .request(
            reqwest::Method::PATCH,
            &format!("/user/repository_invitations/{id}"),
        )?
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(api_error(
            status.as_u16(),
            &response.text().await.unwrap_or_default(),
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bytes::Bytes;
    use http_body_util::Full;
    use hyper::body::Incoming;
    use hyper::{Request, Response};
    use serde_json::json;
    use std::cell::RefCell;
    use std::convert::Infallible;
    use std::sync::{Arc, Mutex};

    thread_local! {
        /// Where the API calls go in tests (a fake server).
        pub(crate) static TEST_BASE: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// A fake provider API: answers by "METHOD path" and keeps what it was asked.
    async fn fake_api(
        routes: Vec<(&'static str, u16, Value)>,
    ) -> Arc<Mutex<Vec<(String, String)>>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        TEST_BASE
            .with(|b| *b.borrow_mut() = Some(format!("http://{}", listener.local_addr().unwrap())));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, routes) = (seen.clone(), Arc::new(routes));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (log, routes) = (log.clone(), routes.clone());
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let (log, routes) = (log.clone(), routes.clone());
                        async move {
                            let key = format!(
                                "{} {}",
                                req.method(),
                                req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("")
                            );
                            let auth = req
                                .headers()
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            log.lock().unwrap().push((key.clone(), auth));
                            let (status, body) = routes
                                .iter()
                                .find(|(k, _, _)| key.starts_with(k))
                                .map(|(_, s, b)| (*s, b.to_string()))
                                .unwrap_or((404, "{\"message\":\"Not Found\"}".into()));
                            let mut response = Response::new(Full::new(Bytes::from(body)));
                            *response.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
                            Ok::<_, Infallible>(response)
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        seen
    }

    fn draft(provider: GitProvider) -> GitAccount {
        GitAccount {
            id: "n1".into(),
            provider,
            host: default_host(provider).into(),
            login: String::new(),
            name: String::new(),
            email: String::new(),
            git_username: String::new(),
            source: TokenSource::Keychain,
        }
    }

    #[tokio::test]
    async fn github_creates_a_repository_for_the_account_or_an_organization() {
        let seen = fake_api(vec![
            ("GET /user/orgs", 200, json!([{ "login": "company" }])),
            ("POST /user/repos", 201, json!({ "full_name": "ana/coleccion", "clone_url": "https://github.com/ana/coleccion.git" })),
            ("POST /orgs/company/repos", 201, json!({ "full_name": "company/api", "clone_url": "https://github.com/company/api.git" })),
        ])
        .await;
        let mut ana = draft(GitProvider::Github);
        ana.login = "ana".into();
        assert_eq!(owners(&ana, "t").await.unwrap(), ["ana", "company"]);
        let mine = create_repo(&ana, "t", "ana", "coleccion", true)
            .await
            .unwrap();
        assert_eq!(mine.clone_url, "https://github.com/ana/coleccion.git");
        let theirs = create_repo(&ana, "t", "company", "api", true)
            .await
            .unwrap();
        assert_eq!(theirs.full_name, "company/api");
        assert!(create_repo(&ana, "t", "ana", "con espacio", true)
            .await
            .is_err());
        let asked: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        assert!(
            asked.contains(&"POST /orgs/company/repos".to_string()),
            "{asked:?}"
        );
    }

    #[tokio::test]
    async fn a_github_token_says_whose_it_is() {
        let seen = fake_api(vec![(
            "GET /user",
            200,
            json!({ "login": "ana", "id": 42, "name": null, "email": null }),
        )])
        .await;
        let account = identify(draft(GitProvider::Github), "ghp_x").await.unwrap();
        assert_eq!(account.login, "ana");
        assert_eq!(account.name, "ana");
        assert_eq!(account.email, "42+ana@users.noreply.github.com");
        assert_eq!(seen.lock().unwrap()[0].1, "Bearer ghp_x");
    }

    #[tokio::test]
    async fn a_gitlab_token_gives_the_commit_email() {
        fake_api(vec![("GET /user", 200, json!({ "username": "ana", "name": "Ana", "email": "a@x.com", "commit_email": "ana@company.com" }))]).await;
        let account = identify(draft(GitProvider::Gitlab), "glpat").await.unwrap();
        assert_eq!(
            (account.login.as_str(), account.email.as_str()),
            ("ana", "ana@company.com")
        );
    }

    #[tokio::test]
    async fn a_bad_token_is_said_plainly() {
        fake_api(vec![(
            "GET /user",
            401,
            json!({ "message": "Bad credentials" }),
        )])
        .await;
        let error = identify(draft(GitProvider::Github), "nope")
            .await
            .unwrap_err();
        assert!(error.contains("401"), "{error}");
        assert!(identify(draft(GitProvider::Github), " ").await.is_err());
    }

    #[tokio::test]
    async fn github_invitations_and_shared_repositories() {
        let seen = fake_api(vec![
            ("GET /user/repository_invitations", 200, json!([{ "id": 7, "repository": { "full_name": "company/api" }, "inviter": { "login": "boss" } }])),
            ("GET /user/repos", 200, json!([{ "full_name": "company/web", "clone_url": "https://github.com/company/web.git", "private": true, "permissions": { "push": true }, "updated_at": "2026-11-28" }])),
            ("PATCH /user/repository_invitations/7", 204, json!(null)),
            ("GET /repos/company/web", 200, json!({ "permissions": { "push": false } })),
        ])
        .await;
        let mut ana = draft(GitProvider::Github);
        ana.login = "ana".into();
        let shared = shared(&ana, "t").await.unwrap();
        assert_eq!(
            shared.invitations[0],
            Invitation {
                id: 7,
                full_name: "company/api".into(),
                inviter: "boss".into()
            }
        );
        assert_eq!(shared.repos[0].full_name, "company/web");
        assert_eq!(shared.repos[0].can_push, Some(true));
        accept_invitation(&ana, "t", 7).await.unwrap();
        let remote = parse_remote("git@github-work:company/web.git").unwrap();
        assert_eq!(can_push(&ana, "t", &remote).await.unwrap(), Some(false));
        let asked: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        assert!(
            asked
                .iter()
                .any(|k| k.starts_with("GET /user/repos?affiliation=collaborator")),
            "{asked:?}"
        );
        assert!(asked.contains(&"PATCH /user/repository_invitations/7".to_string()));
    }

    fn github(id: &str, login: &str) -> GitAccount {
        GitAccount {
            id: id.into(),
            provider: GitProvider::Github,
            host: "github.com".into(),
            login: login.into(),
            name: "Ana".into(),
            email: "ana@example.com".into(),
            git_username: String::new(),
            source: TokenSource::Keychain,
        }
    }

    #[test]
    fn remotes_of_every_form() {
        let r = parse_remote("git@github.com:ana/api.git").unwrap();
        assert_eq!(
            (r.host.as_str(), r.path.as_str(), r.https),
            ("github.com", "ana/api", false)
        );
        let r = parse_remote("ssh://git@gitlab.company.com:2222/team/sub/api.git").unwrap();
        assert_eq!(
            (r.host.as_str(), r.path.as_str()),
            ("gitlab.company.com", "team/sub/api")
        );
        let r = parse_remote("https://user@bitbucket.org/team/api.git").unwrap();
        assert_eq!(
            (r.host.as_str(), r.path.as_str(), r.https),
            ("bitbucket.org", "team/api", true)
        );
        let r = parse_remote("git@github-llillototote:llillototote/pulpo.git").unwrap();
        assert_eq!(r.host, "github-llillototote");
        assert!(parse_remote("C:/repos/api").is_none());
        assert!(parse_remote("https://github.com/").is_none());
    }

    #[test]
    fn an_ssh_alias_matches_its_host_and_becomes_https() {
        let alias = parse_remote("git@github-work:team/api.git").unwrap();
        assert!(alias.matches(&github("a", "ana")));
        assert_eq!(
            alias.https_url("github.com"),
            "https://github.com/team/api.git"
        );
        let other = parse_remote("https://gitlab.com/team/api.git").unwrap();
        assert!(!other.matches(&github("a", "ana")));
    }

    #[test]
    fn git_gets_the_token_through_the_environment_only() {
        let auth = GitAuth::new(&github("a", "ana"), "ghp_secret".into());
        let (args, env) = auth.git_config(Some("git@github-work:team/api.git"));
        assert!(
            args.iter().all(|a| !a.contains("ghp_secret")),
            "never in the arguments"
        );
        assert!(env.contains(&("PULPO_GIT_TOKEN".into(), "ghp_secret".into())));
        assert!(env.contains(&("PULPO_GIT_USERNAME".into(), "ana".into())));
        assert!(
            args.contains(&"credential.helper=".to_string()),
            "other helpers off"
        );
        assert!(args.contains(
            &"url.https://github.com/team/api.git.insteadOf=git@github-work:team/api.git"
                .to_string()
        ));
        let (https_args, _) = auth.git_config(Some("https://github.com/team/api.git"));
        assert!(!https_args.iter().any(|a| a.contains("insteadOf")));
        assert_eq!(
            auth.identity_config(),
            ["-c", "user.name=Ana", "-c", "user.email=ana@example.com"].map(String::from)
        );
    }

    #[test]
    fn a_credential_manager_account_lets_git_ask_it_for_that_user() {
        let mut account = github("a", "ana");
        account.source = TokenSource::CredentialManager;
        let auth = GitAuth::new(&account, String::new());
        let (args, env) = auth.git_config(Some("git@github-work:team/api.git"));
        assert!(env.is_empty(), "no token of Pulpo's");
        assert!(
            !args.iter().any(|a| a.starts_with("credential.helper")),
            "the system helpers stay"
        );
        assert!(args.contains(&"credential.https://github.com.username=ana".to_string()));
        assert!(args
            .iter()
            .any(|a| a.starts_with("url.https://github.com/team/api.git.insteadOf=")));
        let json = serde_json::to_string(&account).unwrap();
        assert!(json.contains("\"source\":\"credentialManager\""));
        let old: GitAccount =
            serde_json::from_str(&json.replace(",\"source\":\"credentialManager\"", "")).unwrap();
        assert_eq!(old.source, TokenSource::Keychain);
    }

    #[test]
    fn the_commit_identity_can_be_changed() {
        let mut list = vec![github("a1", "ana"), github("b2", "ana-company")];
        let changed = set_identity(&mut list, "b2", " Ana (Company) ", "ana@company.com").unwrap();
        assert_eq!(
            (changed.name.as_str(), changed.email.as_str()),
            ("Ana (Company)", "ana@company.com")
        );
        assert_eq!(list[0].email, "ana@example.com", "the other account stays");
        assert!(set_identity(&mut list, "b2", "", "x@y.z").is_err());
        assert!(set_identity(&mut list, "b2", "Ana", "not an e-mail").is_err());
        assert!(set_identity(&mut list, "zz", "Ana", "").is_err());
        let auth = GitAuth::new(&list[1], String::new());
        assert!(auth
            .identity_config()
            .contains(&"user.email=ana@company.com".to_string()));
    }

    #[test]
    fn accounts_and_the_one_of_each_collection_are_kept_apart_from_git() {
        let config = tempfile::tempdir().unwrap();
        let list = vec![github("a1", "ana"), github("b2", "ana-company")];
        save(config.path(), &list).unwrap();
        assert_eq!(load(config.path()), list);
        assert!(save(config.path(), &[github("x", "1"), github("x", "2")]).is_err());
        let ws = tempfile::tempdir().unwrap();
        assert_eq!(for_workspace(ws.path()), None);
        set_for_workspace(ws.path(), Some("b2")).unwrap();
        assert_eq!(for_workspace(ws.path()).as_deref(), Some("b2"));
        assert!(ws.path().join(".pulpo/.gitignore").is_file());
        assert_ne!(token_key("a1"), token_key("b2"));
    }

    #[test]
    fn api_addresses_per_provider() {
        assert_eq!(
            api_base(GitProvider::Github, "github.com"),
            "https://api.github.com"
        );
        assert_eq!(
            api_base(GitProvider::Github, "https://git.corp.com/"),
            "https://git.corp.com/api/v3"
        );
        assert_eq!(
            api_base(GitProvider::Gitlab, "gitlab.com"),
            "https://gitlab.com/api/v4"
        );
        assert_eq!(
            api_base(GitProvider::Bitbucket, "bitbucket.org"),
            "https://api.bitbucket.org/2.0"
        );
        assert_eq!(
            api_base(GitProvider::Gitea, "codeberg.org"),
            "https://codeberg.org/api/v1"
        );
        assert_eq!(
            api_error(401, ""),
            "the token was not accepted (401): check it and its expiry"
        );
    }
}
