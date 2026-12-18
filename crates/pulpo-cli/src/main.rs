use pulpo_core::codegen;
use pulpo_core::collection::{self, TreeNode};
use pulpo_core::data;
use pulpo_core::environment::{self, Environment, SecretStore};
use pulpo_core::http::{self, Header, HttpRequest};
use pulpo_core::import;
use pulpo_core::keychain::Keychain;
use pulpo_core::load;
use pulpo_core::report;
use pulpo_core::run::{self, RunReport};
use pulpo_core::variables::{self, Variables};
use pulpo_core::{HttpMethod, Protocol};
use std::env;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "\
pulpo - run Pulpo collections from the terminal

USAGE:
    pulpo <COMMAND>

COMMANDS:
    init [DIR] [--name NAME]
               Turn a folder into a Pulpo workspace (creates pulpo.yaml)
    ls [DIR]   Print the collection tree of a workspace
    fmt [DIR] [--check]
               Rewrite workspace files in canonical form
               (--check only lists them and fails if any would change)
    import <FILE|-> [DIR] [--into FOLDER]
               Import a Postman, Insomnia, Bruno or Hoppscotch collection, a
               Postman environment, an OpenAPI 3 document, a HAR or .http file
               or a curl command (use - to read it from stdin). For Bruno, give
               its bruno.json.
    export <postman|openapi|http|html> [FOLDER] [-w DIR] [-o FILE]
               Export the workspace (or one folder) as a Postman v2.1
               collection, an OpenAPI 3 document, a .http file or HTML
               documentation (one page, ready for GitHub Pages). Prints it,
               or writes FILE.
    diff [FROM] [TO] [-w DIR] [--markdown] [--exit-code]
               What changed in the collection between two commits, branches
               or tags, request by request (FROM defaults to HEAD, TO to the
               files on disk). --markdown for a pull request comment;
               --exit-code exits with 1 when something changed.
    export env <ENV> [-w DIR] [-o FILE]
               Export an environment as a Postman environment (secret values
               are left empty)
    run [TARGET] [-w DIR] [-e ENV] [options]
               Run requests with their scripts and tests, in order. TARGET is a
               request or folder path inside the workspace (default: all).
               Exits with 1 if a test fails or a request cannot be sent.
               -d, --data FILE      CSV or JSON rows, one iteration each
               -n, --iterations N   run N times (default: one per data row)
               --delay MS           wait between requests
               --retries N          resend after network errors or 5xx
               --bail               stop at the first failure
               --update-snapshots   rewrite snapshots instead of comparing
               --junit FILE         JUnit XML report for CI
               --html FILE          HTML report to open in a browser
               --summary FILE       Markdown summary (for pull requests)
    load [TARGET] [-w DIR] [-e ENV] [-u USERS] [-d DURATION] [--ramp-up SECS]
         [--data FILE]
               Light load test: USERS (default 10, up to 200) run the requests
               in a loop for DURATION (default 30s; 45, 45s or 2m) and the
               percentiles are printed. With --data, user N uses row N.
               Nothing is saved to the workspace.
    mock [FOLDER] [-w DIR] [--port N]
               Serve the saved examples (and the example responses of linked
               OpenAPI files) as a fake API on 127.0.0.1 (default port 4010).
               Pick an answer with the header Prefer: code=404 (or
               example=NAME) or ?__example=NAME. CORS is open; edits apply
               without a restart.
    lint <OPENAPI FILE|-> [--warnings] [--json]
               Check an OpenAPI 3.0/3.1 document against the official schema,
               plus path parameters that are not declared, repeated
               operationIds and $refs that point nowhere. Prints FILE:LINE:
               problems (--json: the full result, with the operations); exits
               with 1 on errors (--warnings: also on warnings).
    scan [-w DIR]
               Find the API contracts of the workspace's repository (OpenAPI,
               .proto, WSDL, GraphQL) and the folders made from them
    sync [FOLDER] [-w DIR] [--from FILE] [--apply] [--remove] [--exit-code]
               Compare folders made from an OpenAPI file with it: new
               operations, gone ones, requests missing a required param,
               header or body. Without FOLDER, every linked folder. --from
               links FOLDER to FILE first (e.g. a collection from Postman).
               --apply adds and completes requests (never changes what you
               wrote); --remove also deletes the gone ones. --exit-code
               exits with 1 when something drifted (for CI).
    chain [FOLDER] [-w DIR] [-e ENV] [--run] [--flow NAME]
               Find which response feeds which request in a folder ({{orderId}}
               ← id of POST /orders, {{token}} ← access_token) from saved
               examples and the folder's OpenAPI contract; --run also calls
               the API in order to learn from real responses. --flow saves
               the result as a flow that passes those values.
    flow ls [-w DIR]
               List the flows of the workspace (flows/*.flow.yaml)
    flow show <FLOW> [-w DIR]
               Print a flow as a tree, subflows expanded
    flow run <FLOW> [-w DIR] [-e ENV] [--data STEP=SET]... [--junit F] [--html F] [--summary F]
               Run a flow: its requests in order, passing the values it saves.
               --data 1=maria sends step 1 with the request's data set 'maria'
               (--data 1= sends it as the request is), for this run only.
               Stops at the first failing step; exits with 1 if it fails.
               --each 1 runs the flow once per data set of step 1, all at once.
    flow from-har <FILE.har> --name NAME [--folder ID] [-w DIR]
               A HAR capture's API calls become a folder and a flow; values a
               response gave and a later request sent back become variables.
    plugins [new NAME] [-w DIR]
               The workspace's plugins (plugins/<id>/plugin.yaml + main.js): the
               {{$functions}} and auths each gives. `new` starts one from an example.
    capture --target URL [--port 8899] [--har FILE] [--name NAME] [-w DIR] [--no-cors] [--lan]
               Stand between an app and its API: point the app to
               http://localhost:8899, Pulpo forwards to URL and prints every call.
               --har keeps them in a HAR file; --name saves them as requests and
               a flow when you press Ctrl+C. CORS is opened for local front ends.
    account [list | use ACCOUNT | use --none] [-w DIR]
               Git accounts (added in the app: browser, code or token) and the
               one this collection pulls, pushes and commits with.
    license [show | add KEY | remove]
               A company licence on this computer (the same one the app shows).
               Pulpo is complete and free; a licence never blocks anything.
    history [QUERY] [-w DIR] [-n N] [--clear]
               What the app sent, newest first (.pulpo/history.jsonl, local):
               time, status, method, request and environment.
    mcp [-w DIR]
               Serve the collection to your AI over MCP (stdio): Claude Code,
               Cursor, Copilot… can list, read, run, create and edit requests,
               import, export and diff. Secret values never reach the AI.
               Claude Code: claude mcp add pulpo -- pulpo mcp
               Without -w it uses the workspace here or the only one below.
    link <REQUEST> [-w DIR]
               Print a pulpo:// link to a request, to share in a chat. It names
               the git repository, not a server: each person's Pulpo opens it
               in their own clone. `pulpo run <LINK>` runs it.
    code <REQUEST> [-w DIR] [-e ENV] [-l LANG] [--resolve] [--secrets]
               Print the request as code: curl (default), fetch, axios, python,
               java, go, csharp or powershell. Variables stay as {{name}}
               unless --resolve; secrets and values set by scripts only
               with --secrets.
    auth login <REQUEST> [-w DIR] [-e ENV]
               Get an OAuth 2.0 token for the auth a request uses (its own or
               a folder's): opens the browser for the authorization code
               grant. Tokens are cached in the OS keychain (never in git) and
               refreshed when they expire.
    auth ls [-w DIR] [-e ENV]
               List the cached OAuth 2.0 tokens of an environment and the
               requests that use them
    auth renew <KEY> [-w DIR] [-e ENV]
               Get a fresh token now (refresh token, token request or login)
    auth revoke <KEY> [-w DIR] [-e ENV]
               Revoke a token at the identity provider (when the auth has a
               revokeUrl) and forget it
    auth clear [-w DIR] [-e ENV]
               Forget the cached OAuth 2.0 tokens of an environment
    env [DIR]  List environments and their variables (secrets are masked)
    secret set <DIR> <ENV> <NAME>
               Store a secret in the OS keychain, reading the value from stdin
    send <METHOD> <URL> [-H 'Name: value']... [-d BODY] [-i] [-w DIR -e ENV]
               Send one HTTP request and print the response body
               -i  also print the status line and headers
               -w/-e  resolve {{variables}} with an environment of a workspace
    version    Print the version
    help       Print this help

Secrets can also come from PULPO_SECRET_<NAME> variables (handy in CI).
More commands (scan, gRPC, WebSocket...) are coming. See https://github.com/pulpo-api/pulpo";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help") | Some("-h") | Some("--help") => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Some("version") | Some("-V") | Some("--version") => {
            println!("pulpo {}", pulpo_core::VERSION);
            ExitCode::SUCCESS
        }
        Some("send") => match parse_send(&args[1..]) {
            Ok(options) => run_send(&options),
            Err(message) => usage_error(&message),
        },
        Some("init") => run_init(&args[1..]),
        Some("ls") => run_ls(&args[1..]),
        Some("fmt") => run_fmt(&args[1..]),
        Some("env") => run_env(&args[1..]),
        Some("secret") => run_secret(&args[1..]),
        Some("import") => run_import(&args[1..]),
        Some("export") => run_export(&args[1..]),
        Some("diff") => run_diff(&args[1..]),
        Some("link") => run_link(&args[1..]),
        Some("mcp") => run_mcp(&args[1..]),
        Some("flow") => run_flow_command(&args[1..]),
        Some("history") => run_history(&args[1..]),
        Some("account") => run_account(&args[1..]),
        Some("license") => run_license(&args[1..]),
        Some("capture") => run_capture(&args[1..]),
        Some("plugins") => run_plugins(&args[1..]),
        Some("scan") => run_scan(&args[1..]),
        Some("lint") => run_lint(&args[1..]),
        Some("mock") => run_mock(&args[1..]),
        Some("chain") => run_chain(&args[1..]),
        Some("sync") => run_sync(&args[1..]),
        Some("run") => run_run(&args[1..]),
        Some("load") => run_load(&args[1..]),
        Some("code") => run_code(&args[1..]),
        Some("auth") => run_auth(&args[1..]),
        Some(other) => usage_error(&format!("unknown command: {other}")),
    }
}

fn run_plugins(args: &[String]) -> ExitCode {
    use pulpo_core::plugins;
    let mut dir = PathBuf::from(".");
    let mut new_name: Option<String> = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("plugins: -w needs a DIR"),
            },
            "new" => match rest.next() {
                Some(n) => new_name = Some(n.clone()),
                None => return usage_error("plugins new: expected a NAME"),
            },
            _ => return usage_error("plugins: expected [new NAME] [-w DIR]"),
        }
    }
    if let Some(name) = new_name {
        return match plugins::create(&dir, &name) {
            Ok(id) => {
                println!("Created plugins/{id}/ (plugin.yaml and main.js): edit main.js, then `pulpo plugins` shows what it gives.");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    let found = plugins::list(&dir);
    if found.is_empty() {
        println!("No plugins. `pulpo plugins new <name>` creates one from an example.");
    }
    let mut broken = false;
    for p in found {
        let version = if p.version.is_empty() {
            String::new()
        } else {
            format!(" v{}", p.version)
        };
        let network = if p.permissions.iter().any(|x| x == "network") {
            "  [network]"
        } else {
            ""
        };
        println!("{} ({}){version}{network}", p.name, p.id);
        if let Some(e) = &p.error {
            broken = true;
            println!("  ✗ {e}");
        }
        for f in &p.functions {
            println!("  function  {{{{${f}}}}}");
        }
        for a in &p.auths {
            println!("  auth      {a}");
        }
    }
    if broken {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_capture(args: &[String]) -> ExitCode {
    use pulpo_core::capture::{self, CaptureOptions, Captured};
    const USAGE: &str = "capture: expected --target URL [--port N] [--har FILE] [--name NAME] [-w DIR] [--no-cors] [--lan]";
    let mut options = CaptureOptions {
        target: String::new(),
        port: 8899,
        cors: true,
        lan: false,
    };
    let (mut har, mut name, mut dir) = (None::<PathBuf>, None::<String>, PathBuf::from("."));
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--target" | "-t" => match rest.next() {
                Some(t) => options.target = t.clone(),
                None => return usage_error(USAGE),
            },
            "--port" | "-p" => match rest.next().and_then(|p| p.parse().ok()) {
                Some(p) => options.port = p,
                None => return usage_error("capture: --port needs a number"),
            },
            "--har" => match rest.next() {
                Some(f) => har = Some(PathBuf::from(f)),
                None => return usage_error(USAGE),
            },
            "--name" => match rest.next() {
                Some(n) => name = Some(n.clone()),
                None => return usage_error(USAGE),
            },
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error(USAGE),
            },
            "--no-cors" => options.cors = false,
            "--lan" => options.lan = true,
            _ => return usage_error(USAGE),
        }
    }
    if options.target.is_empty() {
        return usage_error(USAGE);
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => return fail(format!("could not start the runtime: {e}")),
    };
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Captured>::new()));
    let kept = calls.clone();
    let har_file = har.clone();
    let result = runtime.block_on(async {
        let capture = capture::start(&options, move |call| {
            let outcome = match (&call.error, call.status) {
                (Some(e), _) => format!("✗ {e}"),
                (None, s) => s.to_string(),
            };
            println!(
                "{:>4} {:<7} {}  {} ms",
                outcome, call.method, call.url, call.duration_ms
            );
            if let Ok(mut list) = kept.lock() {
                list.push(call);
                // The HAR is rewritten after every call: Ctrl+C never loses one.
                if let Some(file) = &har_file {
                    let _ = std::fs::write(file, capture::to_har(&list).to_string());
                }
            }
        })
        .await?;
        println!(
            "Capturing {} through http://localhost:{}  (point your app there; Ctrl+C stops)",
            options.target,
            capture.address.port()
        );
        let _ = tokio::signal::ctrl_c().await;
        drop(capture);
        Ok::<(), String>(())
    });
    if let Err(e) = result {
        return fail(e);
    }
    let list = calls.lock().map(|l| l.clone()).unwrap_or_default();
    println!("\n{} calls captured.", list.len());
    if let Some(file) = har {
        println!("HAR saved in {}", file.display());
    }
    if let Some(name) = name {
        if list.is_empty() {
            return ExitCode::SUCCESS;
        }
        let text = capture::to_har(&list).to_string();
        return match pulpo_core::har_flow::flow_from_har(&dir, &text, &name, "") {
            Ok(made) => {
                println!(
                    "Flow {} ({}): {} requests in folder {}",
                    made.flow.name, made.flow.id, made.requests, made.folder_id
                );
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    ExitCode::SUCCESS
}

fn run_license(args: &[String]) -> ExitCode {
    use pulpo_core::license;
    let Some(config) = pulpo_core::git_accounts::app_config_dir() else {
        eprintln!("error: cannot find the app's config folder");
        return ExitCode::FAILURE;
    };
    let describe = |l: &license::License| {
        let t = &l.terms;
        let state = if l.expired {
            format!("expired on {}", t.expires)
        } else {
            format!("valid until {}", t.expires)
        };
        let support = if t.priority_support {
            ", priority support"
        } else {
            ""
        };
        format!(
            "Licensed to {} · {} seats · {state}{support} ({})",
            t.company, t.seats, t.id
        )
    };
    match (args.first().map(String::as_str), args.get(1)) {
        (None | Some("show"), None) => match license::load(&config) {
            None => {
                println!(
                    "No company licence: personal use. Pulpo is complete and free either way."
                );
                ExitCode::SUCCESS
            }
            Some(Ok(l)) => {
                println!("{}", describe(&l));
                ExitCode::SUCCESS
            }
            Some(Err(e)) => {
                eprintln!("error: the saved licence is not valid: {e}");
                ExitCode::FAILURE
            }
        },
        (Some("add"), Some(key)) => match license::save(&config, key) {
            Ok(l) => {
                println!("{}", describe(&l));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        (Some("remove"), None) => match license::remove(&config) {
            Ok(()) => {
                println!("Licence removed from this computer.");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage_error("license: expected [show | add KEY | remove]"),
    }
}

fn run_account(args: &[String]) -> ExitCode {
    use pulpo_core::git_accounts;
    let mut dir = PathBuf::from(".");
    let mut words: Vec<String> = Vec::new();
    let mut none = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("account: -w needs a DIR"),
            },
            "--none" => none = true,
            other if !other.starts_with('-') => words.push(other.to_string()),
            _ => {
                return usage_error("account: expected [list | use ACCOUNT | use --none] [-w DIR]")
            }
        }
    }
    let Some(config) = git_accounts::app_config_dir() else {
        eprintln!("error: cannot find the app's config folder");
        return ExitCode::FAILURE;
    };
    let accounts = git_accounts::load(&config);
    let current = git_accounts::for_workspace(&dir);
    match words.first().map(String::as_str) {
        None | Some("list") => {
            if accounts.is_empty() {
                println!("No git accounts yet: add them in the app (Settings → Git accounts). Git uses its own credentials.");
                return ExitCode::SUCCESS;
            }
            for a in &accounts {
                let mark = if current.as_deref() == Some(a.id.as_str()) {
                    "*"
                } else {
                    " "
                };
                let how = match a.source {
                    git_accounts::TokenSource::Keychain => "token",
                    git_accounts::TokenSource::CredentialManager => "Credential Manager",
                    git_accounts::TokenSource::OAuth => "code",
                };
                println!(
                    "{mark} {:<24} {:<16} {} <{}> · {how}",
                    a.login, a.host, a.name, a.email
                );
            }
            if current.is_none() {
                println!("This collection uses git's own credentials (pulpo account use ACCOUNT to pick one).");
            }
            ExitCode::SUCCESS
        }
        Some("use") => {
            if none {
                return match git_accounts::set_for_workspace(&dir, None) {
                    Ok(()) => {
                        println!("This collection uses git's own credentials again.");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        ExitCode::FAILURE
                    }
                };
            }
            let Some(wanted) = words.get(1) else {
                return usage_error(
                    "account use: name the account (its login, login@host or id), or --none",
                );
            };
            let matches: Vec<&git_accounts::GitAccount> = accounts
                .iter()
                .filter(|a| {
                    &a.id == wanted
                        || &a.login == wanted
                        || format!("{}@{}", a.login, a.host) == *wanted
                })
                .collect();
            match matches.as_slice() {
                [a] => match git_accounts::set_for_workspace(&dir, Some(&a.id)) {
                    Ok(()) => {
                        println!(
                            "This collection now pulls, pushes and commits as {} ({} <{}>).",
                            a.label(),
                            a.name,
                            a.email
                        );
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        ExitCode::FAILURE
                    }
                },
                [] => {
                    eprintln!("error: no git account `{wanted}` (pulpo account list)");
                    ExitCode::FAILURE
                }
                _ => {
                    eprintln!("error: `{wanted}` matches several accounts: write login@host");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => usage_error(&format!("account: unknown action {other}")),
    }
}

fn run_history(args: &[String]) -> ExitCode {
    use pulpo_core::history;
    let mut dir = PathBuf::from(".");
    let mut limit = 30;
    let mut clear = false;
    let mut words: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("history: -w needs a DIR"),
            },
            "-n" => match rest.next().and_then(|n| n.parse().ok()) {
                Some(n) => limit = n,
                None => return usage_error("history: -n needs a number (0 = all)"),
            },
            "--clear" => clear = true,
            other if !other.starts_with('-') => words.push(other.to_string()),
            _ => return usage_error("history: expected [QUERY] [-w DIR] [-n N] [--clear]"),
        }
    }
    if clear {
        return match history::clear(&dir) {
            Ok(()) => {
                println!("History cleared.");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    let entries = history::list(&dir, &words.join(" "), limit);
    if entries.is_empty() {
        println!("Nothing sent yet (the app keeps what it sends in .pulpo/history.jsonl).");
    }
    for e in entries {
        let outcome = match (e.status, &e.error) {
            (Some(s), _) => s.to_string(),
            (None, Some(err)) => format!("✗ {err}"),
            _ => "—".into(),
        };
        let at = e.at.get(..19).unwrap_or(&e.at).replace('T', " ");
        let tests = if e.tests_passed + e.tests_failed > 0 {
            format!(
                "  tests {}/{}",
                e.tests_passed,
                e.tests_passed + e.tests_failed
            )
        } else {
            String::new()
        };
        let set = e.dataset.map(|d| format!(" · {d}")).unwrap_or_default();
        let env = if e.environment.is_empty() {
            String::new()
        } else {
            format!("  [{}]", e.environment)
        };
        println!(
            "{at}  {outcome:<4} {:<7} {}{set}  {}{env}{tests}",
            e.method, e.name, e.url
        );
    }
    ExitCode::SUCCESS
}

/// Splits `[DIR] [flags]` into the directory (default: current) and the remaining flags.
fn dir_and_flags(args: &[String]) -> (PathBuf, Vec<&str>) {
    let mut dir = PathBuf::from(".");
    let mut flags = Vec::new();
    let mut iter = args.iter().peekable();
    if let Some(first) = iter.peek() {
        if !first.starts_with('-') {
            dir = PathBuf::from(first.as_str());
            iter.next();
        }
    }
    flags.extend(iter.map(String::as_str));
    (dir, flags)
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("{message}\n\n{HELP}");
    ExitCode::from(2)
}

fn run_init(args: &[String]) -> ExitCode {
    let (dir, flags) = dir_and_flags(args);
    let name = match flags.as_slice() {
        [] => default_name(&dir),
        ["--name", name] => name.to_string(),
        _ => return usage_error("init: expected [DIR] [--name NAME]"),
    };
    match collection::init_workspace(&dir, &name) {
        Ok(()) => {
            println!(
                "Created {} in {}",
                collection::WORKSPACE_FILE,
                dir.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn default_name(dir: &Path) -> String {
    let absolute = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    absolute
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "My API".to_string())
}

fn run_ls(args: &[String]) -> ExitCode {
    let (dir, flags) = dir_and_flags(args);
    if !flags.is_empty() {
        return usage_error("ls: expected [DIR]");
    }
    match collection::load_workspace(&dir) {
        Ok(workspace) => {
            let mut out = std::io::stdout().lock();
            // A closed pipe (`pulpo ls | head`) is not an error.
            let _ = writeln!(out, "{}", workspace.name)
                .and_then(|_| print_tree(&mut out, &workspace.tree, ""));
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn print_tree(out: &mut impl Write, nodes: &[TreeNode], indent: &str) -> std::io::Result<()> {
    for (i, node) in nodes.iter().enumerate() {
        let last = i + 1 == nodes.len();
        let branch = if last { "└── " } else { "├── " };
        match node {
            TreeNode::Folder { name, children, .. } => {
                writeln!(out, "{indent}{branch}{name}/")?;
                let next = format!("{indent}{}", if last { "    " } else { "│   " });
                print_tree(out, children, &next)?;
            }
            TreeNode::Request(entry) => {
                let label = if entry.protocol == Protocol::Http {
                    entry.request.method.to_string()
                } else {
                    entry.protocol.as_str().to_uppercase()
                };
                writeln!(
                    out,
                    "{indent}{branch}{label:<7} {}  {}",
                    entry.name, entry.request.url
                )?;
            }
        }
    }
    Ok(())
}

fn run_fmt(args: &[String]) -> ExitCode {
    let (dir, flags) = dir_and_flags(args);
    let check = match flags.as_slice() {
        [] => false,
        ["--check"] => true,
        _ => return usage_error("fmt: expected [DIR] [--check]"),
    };
    match collection::format_workspace(&dir, check) {
        Ok(changed) if changed.is_empty() => {
            println!("All files are formatted.");
            ExitCode::SUCCESS
        }
        Ok(changed) => {
            for file in &changed {
                println!(
                    "{}{file}",
                    if check { "would format " } else { "formatted " }
                );
            }
            if check {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => fail(e),
    }
}

/// Finds an environment by its name (case-insensitive), file name or id.
fn find_environment(
    dir: &Path,
    wanted: &str,
    store: &dyn SecretStore,
) -> Result<Environment, String> {
    let all = environment::list_environments(dir, store).map_err(|e| e.to_string())?;
    let wanted_lower = wanted.to_lowercase();
    all.iter()
        .find(|e| {
            e.name.to_lowercase() == wanted_lower
                || e.id == wanted
                || e.id == format!("{}/{wanted}.yaml", environment::ENVIRONMENTS_DIR)
        })
        .cloned()
        .ok_or_else(|| {
            let names: Vec<_> = all.iter().map(|e| e.name.as_str()).collect();
            format!(
                "no environment '{wanted}' (available: {})",
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            )
        })
}

fn run_env(args: &[String]) -> ExitCode {
    let (dir, flags) = dir_and_flags(args);
    if !flags.is_empty() {
        return usage_error("env: expected [DIR]");
    }
    match environment::list_environments(&dir, &Keychain) {
        Ok(envs) if envs.is_empty() => {
            println!("No environments. Create one in the app or add environments/<name>.yaml.");
            ExitCode::SUCCESS
        }
        Ok(envs) => {
            let mut out = std::io::stdout().lock();
            for env in envs {
                if writeln!(out, "{}  ({})", env.name, env.id).is_err() {
                    break;
                }
                for var in env.variables {
                    let value = match (var.secret, var.has_value) {
                        (true, true) => "•••• (in keychain)".to_string(),
                        (true, false) => "(secret not set)".to_string(),
                        (false, _) => var.value,
                    };
                    let _ = writeln!(out, "    {} = {value}", var.name);
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn run_secret(args: &[String]) -> ExitCode {
    let [action, dir, env_name, name] = args else {
        return usage_error("secret: expected set <DIR> <ENV> <NAME>");
    };
    if action != "set" {
        return usage_error("secret: expected set <DIR> <ENV> <NAME>");
    }
    let dir = Path::new(dir);
    let mut env = match find_environment(dir, env_name, &Keychain) {
        Ok(env) => env,
        Err(e) => return fail(e),
    };
    let Some(var) = env.variables.iter_mut().find(|v| &v.name == name) else {
        return fail(format!("'{name}' is not a variable of {}", env.name));
    };
    if !var.secret {
        return fail(format!(
            "'{name}' is not marked secret in {}; set `secret: true` first",
            env.id
        ));
    }
    eprintln!("Value for {name} (input is not stored in your shell history):");
    let mut value = String::new();
    if std::io::stdin().lock().read_line(&mut value).is_err() {
        return fail("could not read the value");
    }
    var.value = value.trim_end_matches(['\r', '\n']).to_string();
    if var.value.is_empty() {
        return fail("empty value, nothing stored");
    }
    match environment::save_environment(dir, &env, &Keychain) {
        Ok(()) => {
            println!("Stored {name} for {} in the OS keychain.", env.name);
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn run_chain(args: &[String]) -> ExitCode {
    const USAGE: &str = "chain: expected [FOLDER] [-w DIR] [-e ENV] [--run] [--flow NAME]";
    let mut folder = String::new();
    let mut dir = PathBuf::from(".");
    let mut env_name: Option<String> = None;
    let mut run_requests = false;
    let mut flow_name: Option<String> = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("chain: -w needs a DIR"),
            },
            "-e" | "--env" => match rest.next() {
                Some(e) => env_name = Some(e.clone()),
                None => return usage_error("chain: -e needs an ENV"),
            },
            "--flow" => match rest.next() {
                Some(n) => flow_name = Some(n.clone()),
                None => return usage_error("chain: --flow needs a NAME"),
            },
            "--run" => run_requests = true,
            other if !other.starts_with('-') && folder.is_empty() => {
                folder = other.replace('\\', "/").trim_matches('/').to_string()
            }
            _ => return usage_error(USAGE),
        }
    }
    let environment_id = match &env_name {
        Some(name) => match find_environment(&dir, name, &Keychain) {
            Ok(env) => Some(env.id),
            Err(e) => return fail(e),
        },
        None => None,
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return fail(format!("could not start the runtime: {e}")),
    };
    let chain = match runtime.block_on(pulpo_core::chain::chain(
        &dir,
        &folder,
        environment_id.as_deref(),
        &Keychain,
        run_requests,
    )) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    print!("{}", pulpo_core::chain::to_text(&chain));
    if let Some(name) = flow_name {
        match pulpo_core::flow::save_flow(&dir, &pulpo_core::chain::to_flow(&chain, &name)) {
            Ok(f) => println!("Saved the flow {} in flows/{}.flow.yaml", f.name, f.id),
            Err(e) => return fail(e),
        }
    }
    ExitCode::SUCCESS
}

fn run_mock(args: &[String]) -> ExitCode {
    const USAGE: &str = "mock: expected [FOLDER] [-w DIR] [--port N]";
    let mut folder = String::new();
    let mut dir = PathBuf::from(".");
    let mut port: u16 = 4010;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("mock: -w needs a DIR"),
            },
            "--port" | "-p" => match rest.next().and_then(|p| p.parse().ok()) {
                Some(p) => port = p,
                None => return usage_error("mock: --port needs a number"),
            },
            other if !other.starts_with('-') && folder.is_empty() => {
                folder = other.replace('\\', "/").trim_matches('/').to_string()
            }
            _ => return usage_error(USAGE),
        }
    }
    let routes = match pulpo_core::mock::routes(&dir, &folder) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    if routes.is_empty() {
        println!("Nothing to serve: save examples of responses first (Examples tab, or Save as example), or link an OpenAPI file.");
        return ExitCode::FAILURE;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => return fail(format!("could not start the runtime: {e}")),
    };
    runtime.block_on(async {
        let mock = match pulpo_core::mock::start(&dir, &folder, port, |hit| {
            let matched = if hit.matched.is_empty() {
                "no mock".to_string()
            } else {
                hit.matched
            };
            println!(
                "{:>4} {:<7} {}  {matched}",
                hit.status, hit.method, hit.path
            );
        })
        .await
        {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        println!(
            "Mock on http://{}  ({} routes, Ctrl+C stops it)",
            mock.address,
            routes.len()
        );
        for r in &routes {
            let answers: Vec<String> = r
                .answers
                .iter()
                .map(|a| format!("{} {}", a.status, a.name))
                .collect();
            println!(
                "  {:<7} {:<40} {}  [{}]",
                r.method,
                r.path,
                r.name,
                answers.join(", ")
            );
        }
        let _ = tokio::signal::ctrl_c().await;
        drop(mock);
        ExitCode::SUCCESS
    })
}

fn run_lint(args: &[String]) -> ExitCode {
    use pulpo_core::openapi_check::{check, Severity};
    const USAGE: &str = "lint: expected <OPENAPI FILE|-> [--warnings] [--json]";
    let (mut file, mut strict, mut json) = (None, false, false);
    for arg in args {
        match arg.as_str() {
            "--warnings" => strict = true,
            "--json" => json = true,
            _ if file.is_none() && (arg == "-" || !arg.starts_with('-')) => file = Some(arg),
            _ => return usage_error(USAGE),
        }
    }
    let Some(file) = file else {
        return usage_error(USAGE);
    };
    let read = if file == "-" {
        std::io::read_to_string(std::io::stdin())
    } else {
        std::fs::read_to_string(file)
    };
    let text = match read {
        Ok(text) => text,
        Err(e) => return fail(format!("{file}: {e}")),
    };
    let result = check(&text);
    let errors = result.errors();
    let warnings = result.problems.len() - errors;
    let failed = errors > 0 || (strict && warnings > 0);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
        return if failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }
    for p in &result.problems {
        let kind = match p.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let line = p.line.map(|l| format!(":{l}")).unwrap_or_default();
        println!("{file}{line}: {kind}: {}", p.message);
    }
    println!(
        "{} {} · {} operations · {errors} errors, {warnings} warnings",
        if result.title.is_empty() {
            "?"
        } else {
            &result.title
        },
        result.openapi,
        result.operations.len()
    );
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_scan(args: &[String]) -> ExitCode {
    let dir = match args {
        [] => PathBuf::from("."),
        [flag, dir] if flag == "-w" || flag == "--workspace" => PathBuf::from(dir),
        _ => return usage_error("scan: expected [-w DIR]"),
    };
    let found = match pulpo_core::sync::scan(&dir) {
        Ok(found) => found,
        Err(e) => return fail(e),
    };
    if found.is_empty() {
        println!("No API contracts found (OpenAPI, .proto, WSDL, GraphQL).");
        return ExitCode::SUCCESS;
    }
    for c in &found {
        let state = match (&c.folder, c.supported) {
            (Some(folder), _) => format!("→ {folder}"),
            (None, true) => "not imported: pulpo import <file>".to_string(),
            (None, false) => c.note.clone().unwrap_or_default(),
        };
        println!(
            "{:<8} {:>4}  {}  ({})  {state}",
            c.kind, c.operations, c.path, c.title
        );
    }
    ExitCode::SUCCESS
}

fn run_sync(args: &[String]) -> ExitCode {
    use pulpo_core::sync;
    const USAGE: &str =
        "sync: expected [FOLDER] [-w DIR] [--from FILE] [--apply] [--remove] [--exit-code]";
    let mut folder: Option<String> = None;
    let mut dir = PathBuf::from(".");
    let mut from: Option<PathBuf> = None;
    let (mut apply, mut remove, mut exit_code) = (false, false, false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("sync: -w needs a DIR"),
            },
            "--from" => match rest.next() {
                Some(f) => from = Some(PathBuf::from(f)),
                None => return usage_error("sync: --from needs a FILE"),
            },
            "--apply" => apply = true,
            "--remove" => remove = true,
            "--exit-code" => exit_code = true,
            other if !other.starts_with('-') && folder.is_none() => {
                folder = Some(other.replace('\\', "/").trim_matches('/').to_string())
            }
            _ => return usage_error(USAGE),
        }
    }
    let folders: Vec<String> = match (&folder, &from) {
        (Some(f), Some(file)) => match sync::link(&dir, f, file) {
            Ok(_) => vec![f.clone()],
            Err(e) => return fail(e),
        },
        (None, Some(_)) => return usage_error("sync: --from needs a FOLDER to link"),
        (Some(f), None) => vec![f.clone()],
        (None, None) => match sync::sources(&dir) {
            Ok(list) if list.is_empty() => {
                println!("No folder is linked to a contract. Import an OpenAPI file, or: pulpo sync <FOLDER> --from <file>");
                return ExitCode::SUCCESS;
            }
            Ok(list) => list.into_iter().map(|(id, _)| id).collect(),
            Err(e) => return fail(e),
        },
    };
    let mut drifted = false;
    let mut failed = false;
    for id in folders {
        let drift = match sync::drift(&dir, &id, None) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("error: {e}");
                failed = true;
                continue;
            }
        };
        print!("{}", sync::to_text(&drift));
        drifted |= !drift.is_empty();
        if apply && !drift.is_empty() {
            let mut selection = sync::Selection::safe(&drift);
            if remove {
                selection.remove = drift.removed.iter().map(|d| d.target.clone()).collect();
            }
            match sync::apply(&dir, &id, &selection) {
                Ok(done) => println!(
                    "Applied: {} added, {} completed, {} removed{}\n",
                    done.added.len(),
                    done.updated.len(),
                    done.removed.len(),
                    if !remove && !drift.removed.is_empty() {
                        " (gone ones kept: add --remove to delete them)"
                    } else {
                        ""
                    }
                ),
                Err(e) => {
                    eprintln!("error: {e}");
                    failed = true;
                }
            }
        }
    }
    if failed || (exit_code && drifted && !apply) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_flow_command(args: &[String]) -> ExitCode {
    use pulpo_core::flow;
    const USAGE: &str = "flow: expected ls, show <FLOW>, run <FLOW> [-w DIR] [-e ENV] [--data STEP=SET] [--each STEP] [--junit F] [--html F] [--summary F], or from-har <FILE.har> --name NAME [--folder ID] [-w DIR]";
    let Some(action) = args.first() else {
        return usage_error(USAGE);
    };
    let mut target = String::new();
    let mut raw_target = String::new();
    let mut name: Option<String> = None;
    let mut into_folder = String::new();
    let mut dir = PathBuf::from(".");
    let mut env_name: Option<String> = None;
    let mut outputs: Vec<(String, PathBuf)> = Vec::new();
    let mut choices: std::collections::HashMap<String, String> = Default::default();
    let mut each: Option<String> = None;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("flow: -w needs a DIR"),
            },
            "-e" | "--env" => match rest.next() {
                Some(e) => env_name = Some(e.clone()),
                None => return usage_error("flow: -e needs an ENV"),
            },
            "-d" | "--data" => match rest.next().and_then(|c| c.split_once('=')) {
                Some((step, set)) if !step.trim().is_empty() => {
                    choices.insert(step.trim().to_string(), set.trim().to_string());
                }
                _ => return usage_error("flow: --data needs STEP=SET, like 1=maria"),
            },
            "--each" => match rest.next() {
                Some(step) => each = Some(step.trim().to_string()),
                None => return usage_error("flow: --each needs a STEP, like 1"),
            },
            "--name" => match rest.next() {
                Some(n) => name = Some(n.clone()),
                None => return usage_error("flow: --name needs a NAME"),
            },
            "--folder" => match rest.next() {
                Some(f) => into_folder = f.replace('\\', "/").trim_matches('/').to_string(),
                None => return usage_error("flow: --folder needs a folder ID"),
            },
            flag @ ("--junit" | "--html" | "--summary") => match rest.next() {
                Some(f) => outputs.push((flag.to_string(), PathBuf::from(f))),
                None => return usage_error(&format!("flow: {flag} needs a FILE")),
            },
            other if !other.starts_with('-') && target.is_empty() => {
                raw_target = other.to_string();
                // Accept `agendar`, `agendar.flow.yaml` or `flows/agendar.flow.yaml`.
                let name = other.replace('\\', "/");
                let name = name.rsplit('/').next().unwrap_or(&name).to_string();
                target = name.trim_end_matches(flow::FLOW_SUFFIX).to_string();
            }
            _ => return usage_error(USAGE),
        }
    }
    match action.as_str() {
        "from-har" => {
            if raw_target.is_empty() {
                return usage_error("flow from-har: expected a FILE.har");
            }
            let text = match std::fs::read_to_string(&raw_target) {
                Ok(text) => text,
                Err(e) => return fail(format!("{raw_target}: {e}")),
            };
            let stem = Path::new(&raw_target)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "From HAR".into());
            let name = name.unwrap_or(stem);
            match pulpo_core::har_flow::flow_from_har(&dir, &text, &name, &into_folder) {
                Ok(made) => {
                    println!(
                        "Flow {} ({}): {} requests in folder {}",
                        made.flow.name, made.flow.id, made.requests, made.folder_id
                    );
                    for link in &made.links {
                        println!("  {link}");
                    }
                    for warning in &made.warnings {
                        println!("  ! {warning}");
                    }
                    println!("Run it with: pulpo flow run {}", made.flow.id);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "ls" => match flow::list_flows(&dir) {
            Ok(flows) => {
                if flows.is_empty() {
                    println!("No flows yet. Add one in flows/<name>.flow.yaml or from the app.");
                }
                for f in flows {
                    println!("{:<28} {} ({} steps)", f.id, f.name, f.steps.len());
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "show" => match flow::plan(&dir, &target) {
            Ok(nodes) => {
                for node in nodes {
                    let indent = "    ".repeat(node.depth);
                    let line = match node.kind.as_str() {
                        "flow" => format!("{indent}{} ↳ flow {}", node.path, node.name),
                        _ => {
                            format!(
                                "{indent}{} {:<7} {}  {}{}{}",
                                node.path,
                                node.method,
                                node.name,
                                node.url,
                                if node.save.is_empty() {
                                    String::new()
                                } else {
                                    format!("  → saves {}", node.save.join(", "))
                                },
                                node.expect
                                    .map(|s| format!("  (expects {s})"))
                                    .unwrap_or_default()
                            ) + &match (&node.dataset, node.datasets.is_empty()) {
                                (Some(set), _) => format!("  [data: {set}]"),
                                (None, false) => format!(
                                    "  [data sets: {}]",
                                    node.datasets
                                        .iter()
                                        .map(|(n, _)| n.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ),
                                (None, true) => String::new(),
                            }
                        }
                    };
                    println!("{line}");
                    if let Some(problem) = node.problem {
                        println!("{indent}    ✗ {problem}");
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "run" => {
            if target.is_empty() {
                return usage_error("flow run: expected a FLOW (see pulpo flow ls)");
            }
            let environment_id = match &env_name {
                Some(name) => match find_environment(&dir, name, &Keychain) {
                    Ok(env) => Some(env.id),
                    Err(e) => return fail(e),
                },
                None => None,
            };
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => return fail(format!("could not start the runtime: {e}")),
            };
            // One run per data set of a step, all at once: a line per user.
            if let Some(step) = &each {
                let runs = match runtime.block_on(flow::run_flow_each(
                    &dir,
                    &target,
                    environment_id.as_deref(),
                    &Keychain,
                    &choices,
                    step,
                )) {
                    Ok(runs) => runs,
                    Err(e) => return fail(e),
                };
                for run in &runs {
                    let detail = match (&run.report, &run.error) {
                        (_, Some(e)) => e.clone(),
                        (Some(report), _) => report
                            .steps
                            .iter()
                            .find(|s| s.state == "failed")
                            .map(|s| {
                                let what = s
                                    .report
                                    .as_ref()
                                    .map(|r| r.name.clone())
                                    .or(s.note.clone())
                                    .unwrap_or_default();
                                format!("fails at step {}: {what}", s.path)
                            })
                            .unwrap_or_default(),
                        _ => String::new(),
                    };
                    println!(
                        "{} {:<20} {:>6} ms  {detail}",
                        if run.passed() { "✓" } else { "✗" },
                        run.dataset,
                        run.duration_ms
                    );
                }
                let passed = runs.iter().filter(|r| r.passed()).count();
                println!("\n{passed}/{} data sets passed", runs.len());
                return if passed == runs.len() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            let mut print = |event: &flow::StepEvent| match event.state.as_str() {
                "skipped" => match &event.note {
                    Some(note) => println!("- {}  skipped ({note})", event.path),
                    None => println!("- {}  skipped", event.path),
                },
                "running" => {}
                _ => {
                    if let Some(report) = &event.report {
                        print_report(report);
                    }
                    let extra: Vec<&str> = [event.iteration.as_deref(), event.note.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect();
                    if !extra.is_empty() {
                        let mark = if event.state == "failed" { "✗" } else { "·" };
                        println!("  {mark} {}  {}", event.path, extra.join(" · "));
                    }
                    for (var, value) in &event.saved {
                        let shown: String = value.chars().take(40).collect();
                        println!("    → {var} = {shown}");
                    }
                }
            };
            let result = runtime.block_on(flow::run_flow_with(
                &dir,
                &target,
                environment_id.as_deref(),
                &Keychain,
                &choices,
                &mut print,
            ));
            let report = match result {
                Ok(report) => report,
                Err(e) => return fail(e),
            };
            let reports = report.run_reports();
            println!(
                "\nFlow {}: {}",
                report.flow,
                if report.passed { "passed" } else { "failed" }
            );
            for (flag, path) in outputs {
                let text = match flag.as_str() {
                    "--junit" => report::junit_xml(&report.flow, &reports),
                    "--html" => report::html_report(&report.flow, &reports, &report::now()),
                    _ => report::markdown_summary(&report.flow, &reports),
                };
                if let Err(e) = std::fs::write(&path, text) {
                    return fail(format!("{}: {e}", path.display()));
                }
                println!("Wrote {}", path.display());
            }
            if report.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        _ => usage_error(USAGE),
    }
}

fn run_mcp(args: &[String]) -> ExitCode {
    let dir = match args {
        [] => None,
        [flag, dir] if flag == "-w" || flag == "--workspace" => Some(PathBuf::from(dir)),
        _ => return usage_error("mcp: expected [-w DIR]"),
    };
    let here = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = dir
        .or_else(|| pulpo_core::mcp::find_workspace(&here))
        .unwrap_or(here);
    // stdout carries the protocol: anything else goes to stderr.
    eprintln!("pulpo mcp: serving {}", root.display());
    let server = match pulpo_core::mcp::Server::new(root, &Keychain) {
        Ok(server) => server,
        Err(e) => return fail(e),
    };
    let stdin = std::io::stdin();
    match server.serve(stdin.lock(), std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e.to_string()),
    }
}

fn run_link(args: &[String]) -> ExitCode {
    let mut target = String::new();
    let mut dir = PathBuf::from(".");
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("link: -w needs a DIR"),
            },
            other if !other.starts_with('-') && target.is_empty() => {
                target = other.replace('\\', "/")
            }
            _ => return usage_error("link: expected <REQUEST> [-w DIR]"),
        }
    }
    if target.is_empty() {
        return usage_error("link: expected <REQUEST> [-w DIR]");
    }
    match pulpo_core::link::make(&dir, &target) {
        Ok(link) => {
            println!("{link}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn run_diff(args: &[String]) -> ExitCode {
    let mut refs: Vec<String> = Vec::new();
    let mut dir = PathBuf::from(".");
    let mut markdown = false;
    let mut exit_code = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("diff: -w needs a DIR"),
            },
            "--markdown" | "--md" => markdown = true,
            "--exit-code" => exit_code = true,
            other if !other.starts_with('-') && refs.len() < 2 => refs.push(other.to_string()),
            _ => {
                return usage_error(
                    "diff: expected [FROM] [TO] [-w DIR] [--markdown] [--exit-code]",
                )
            }
        }
    }
    let from = refs.first().map(String::as_str).unwrap_or("HEAD");
    let diff = match pulpo_core::diff::diff_refs(&dir, from, refs.get(1).map(String::as_str)) {
        Ok(diff) => diff,
        Err(e) => return fail(e),
    };
    if markdown {
        print!("{}", pulpo_core::diff::to_markdown(&diff));
    } else {
        print!("{}", pulpo_core::diff::to_text(&diff));
    }
    if exit_code && !diff.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_export(args: &[String]) -> ExitCode {
    const USAGE: &str =
        "export: expected <postman|openapi|http|html> [FOLDER] [-w DIR] [-o FILE] or env <ENV> [-w DIR] [-o FILE]";
    let Some(kind) = args.first() else {
        return usage_error(USAGE);
    };
    let mut target = String::new();
    let mut dir = PathBuf::from(".");
    let mut output: Option<PathBuf> = None;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("export: -w needs a DIR"),
            },
            "-o" | "--output" => match rest.next() {
                Some(f) => output = Some(PathBuf::from(f)),
                None => return usage_error("export: -o needs a FILE"),
            },
            other if !other.starts_with('-') && target.is_empty() => {
                target = other.replace('\\', "/").trim_matches('/').to_string()
            }
            _ => return usage_error(USAGE),
        }
    }
    let exported = if kind == "env" {
        if target.is_empty() {
            return usage_error("export env: expected an ENV name");
        }
        match find_environment(&dir, &target, &Keychain) {
            Ok(env) => pulpo_core::export::export_environment(&dir, &env.id, &Keychain)
                .map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        let Some(format) = pulpo_core::export::ExportFormat::parse(kind) else {
            return usage_error(USAGE);
        };
        pulpo_core::export::export(&dir, &target, format).map_err(|e| e.to_string())
    };
    let exported = match exported {
        Ok(exported) => exported,
        Err(e) => return fail(e),
    };
    for warning in &exported.warnings {
        eprintln!("warning: {warning}");
    }
    match output {
        Some(path) => match std::fs::write(&path, &exported.text) {
            Ok(()) => {
                eprintln!("Wrote {} ({} requests)", path.display(), exported.requests);
                ExitCode::SUCCESS
            }
            Err(e) => fail(format!("{}: {e}", path.display())),
        },
        None => {
            print!("{}", exported.text);
            ExitCode::SUCCESS
        }
    }
}

fn run_import(args: &[String]) -> ExitCode {
    let Some(source) = args.first() else {
        return usage_error("import: expected <FILE|-> [DIR] [--into FOLDER]");
    };
    let (dir, flags) = dir_and_flags(&args[1..]);
    let folder = match flags.as_slice() {
        [] => String::new(),
        ["--into", folder] => folder.trim_matches('/').to_string(),
        _ => return usage_error("import: expected <FILE|-> [DIR] [--into FOLDER]"),
    };
    let text = if source == "-" {
        let mut text = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut text) {
            return fail(format!("could not read stdin: {e}"));
        }
        text
    } else {
        // parse_file reads it (a Bruno collection is a folder).
        String::new()
    };
    if source != "-" && !Path::new(source).exists() {
        return fail(format!("{source}: no such file or folder"));
    }
    if !dir.join(collection::WORKSPACE_FILE).is_file() {
        let name = default_name(&dir);
        if let Err(e) = collection::init_workspace(&dir, &name) {
            return fail(e);
        }
        println!(
            "Created {} in {}",
            collection::WORKSPACE_FILE,
            dir.display()
        );
    }
    let parsed = if source == "-" {
        import::parse(&text)
    } else {
        import::parse_file(Path::new(source))
    };
    let plan = match parsed {
        Ok(plan) => plan,
        Err(e) => return fail(e),
    };
    match import::apply(&dir, &folder, &plan, &Keychain) {
        Ok(summary) => {
            if source != "-" {
                pulpo_core::sync::remember(
                    &dir,
                    &summary.folder_id,
                    plan.format,
                    Path::new(source),
                );
            }
            println!(
                "Imported {}: {} requests, {} folders{}{}",
                plan.format.label(),
                summary.requests,
                summary.folders,
                if summary.environments.is_empty() {
                    String::new()
                } else {
                    format!(", environments: {}", summary.environments.join(", "))
                },
                if summary.folder_id.is_empty() {
                    String::new()
                } else {
                    format!(" (in {})", summary.folder_id)
                },
            );
            for warning in &summary.warnings {
                println!("  ! {warning}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn run_code(args: &[String]) -> ExitCode {
    let mut target = String::new();
    let mut dir = PathBuf::from(".");
    let mut env_name: Option<String> = None;
    let mut language = codegen::Language::Curl;
    let mut options = codegen::CodeOptions::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("code: -w needs a DIR"),
            },
            "-e" | "--env" => match rest.next() {
                Some(e) => env_name = Some(e.clone()),
                None => return usage_error("code: -e needs an ENV"),
            },
            "-l" | "--lang" => match rest.next().and_then(|l| codegen::Language::parse(l)) {
                Some(l) => language = l,
                None => {
                    let ids: Vec<_> = codegen::Language::ALL.iter().map(|l| l.id()).collect();
                    return usage_error(&format!("code: -l needs one of {}", ids.join(", ")));
                }
            },
            "--resolve" => options.resolve = true,
            "--secrets" => options.include_secrets = true,
            other if !other.starts_with('-') && target.is_empty() => {
                target = other.replace('\\', "/")
            }
            other => return usage_error(&format!("code: unexpected {other}")),
        }
    }
    if target.is_empty() {
        return usage_error("code: expected a REQUEST (its path inside the workspace)");
    }
    let entry = match collection::load_request(&dir, &target) {
        Ok(entry) => entry,
        Err(e) => return fail(e),
    };
    let environment_id = match &env_name {
        Some(name) => match find_environment(&dir, name, &Keychain) {
            Ok(env) => Some(env.id),
            Err(e) => return fail(e),
        },
        None => None,
    };
    match codegen::for_entry(
        &dir,
        &entry,
        environment_id.as_deref(),
        &Keychain,
        language,
        options,
    ) {
        Ok(code) => {
            let _ = writeln!(std::io::stdout(), "{code}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn run_auth(args: &[String]) -> ExitCode {
    let action = args.first().map(String::as_str).unwrap_or("");
    let mut target = String::new();
    let mut dir = PathBuf::from(".");
    let mut env_name: Option<String> = None;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => match rest.next() {
                Some(d) => dir = PathBuf::from(d),
                None => return usage_error("auth: -w needs a DIR"),
            },
            "-e" | "--env" => match rest.next() {
                Some(e) => env_name = Some(e.clone()),
                None => return usage_error("auth: -e needs an ENV"),
            },
            other
                if !other.starts_with('-')
                    && target.is_empty()
                    && matches!(action, "login" | "renew" | "revoke") =>
            {
                target = other.replace('\\', "/")
            }
            other => return usage_error(&format!("auth: unexpected {other}")),
        }
    }
    let environment_id = match &env_name {
        Some(name) => match find_environment(&dir, name, &Keychain) {
            Ok(env) => Some(env.id),
            Err(e) => return fail(e),
        },
        None => None,
    };
    let environment_id = environment_id.as_deref();
    match action {
        "login" => {
            if target.is_empty() {
                return usage_error(
                    "auth login: expected a REQUEST (its path inside the workspace)",
                );
            }
            let entry = match collection::load_request(&dir, &target) {
                Ok(entry) => entry,
                Err(e) => return fail(e),
            };
            let found = collection::effective_auth(&dir, &entry)
                .and_then(|(auth, _)| Ok((auth, collection::effective_settings(&dir, &entry)?)));
            let (config, settings) = match found {
                Ok((http::Auth::OAuth2(config), settings)) => (config, settings),
                Ok((auth, _)) => {
                    return fail(format!("{target} uses {}, not OAuth 2.0", auth.label()))
                }
                Err(e) => return fail(e),
            };
            let open = |url: &str| {
                eprintln!(
                    "Opening the login page in your browser. If it does not open, visit:\n{url}\n"
                );
                if let Err(e) = pulpo_core::oauth::open_browser(url) {
                    eprintln!("{e}");
                }
                Ok(())
            };
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => return fail(format!("could not start the runtime: {e}")),
            };
            match runtime.block_on(run::oauth_login(
                &dir,
                environment_id,
                &Keychain,
                &config,
                &settings,
                &open,
            )) {
                Ok(info) => {
                    println!("Got an access token ({}…){}", info.preview, expiry(&info));
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "ls" => {
            let tokens = match run::oauth_tokens(&dir, environment_id, &Keychain) {
                Ok(tokens) => tokens,
                Err(e) => return fail(e),
            };
            if tokens.is_empty() {
                println!("No OAuth 2.0 tokens cached.");
            }
            for token in &tokens {
                let info = &token.info;
                println!(
                    "{}  {}  {}  client {}{}{}{}",
                    info.key,
                    info.grant.as_str(),
                    info.token_url,
                    info.client_id,
                    expiry(info),
                    if info.has_refresh {
                        ", can refresh"
                    } else {
                        ""
                    },
                    if token.can_revoke { ", can revoke" } else { "" }
                );
                if token.used_by.is_empty() {
                    println!("    used by no request now");
                }
                for id in &token.used_by {
                    println!("    {id}");
                }
            }
            ExitCode::SUCCESS
        }
        "renew" | "revoke" => {
            if target.is_empty() {
                return usage_error(&format!("auth {action}: expected a KEY (see auth ls)"));
            }
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => return fail(format!("could not start the runtime: {e}")),
            };
            if action == "renew" {
                let open = |url: &str| {
                    eprintln!("Opening the login page in your browser. If it does not open, visit:\n{url}\n");
                    if let Err(e) = pulpo_core::oauth::open_browser(url) {
                        eprintln!("{e}");
                    }
                    Ok(())
                };
                match runtime.block_on(run::oauth_renew(
                    &dir,
                    environment_id,
                    &Keychain,
                    &target,
                    &open,
                )) {
                    Ok(info) => {
                        println!("Got an access token ({}…){}", info.preview, expiry(&info));
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            } else {
                match runtime.block_on(run::oauth_revoke(&dir, environment_id, &Keychain, &target))
                {
                    Ok(None) => {
                        println!("Revoked and forgotten.");
                        ExitCode::SUCCESS
                    }
                    Ok(Some(note)) => {
                        println!("Forgotten ({note}).");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                }
            }
        }
        "clear" => match pulpo_core::oauth::clear_tokens(&dir, environment_id, &Keychain) {
            Ok(count) => {
                println!("Forgot {count} token(s).");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        _ => usage_error("auth: expected login, ls, renew, revoke or clear"),
    }
}

/// `", expires in 59 min"`, `", expired"` or nothing.
fn expiry(info: &pulpo_core::oauth::TokenInfo) -> String {
    match info.expires_at {
        None => String::new(),
        Some(_) if !info.valid => ", expired".into(),
        Some(at) => {
            let secs = at.saturating_sub(pulpo_core::oauth::now());
            if secs >= 120 {
                format!(", expires in {} min", secs / 60)
            } else {
                format!(", expires in {secs} s")
            }
        }
    }
}

/// Parses `"30"`, `"30s"`, `"2m"` into seconds.
fn parse_seconds(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(minutes) = text.strip_suffix('m') {
        return minutes.parse::<u64>().ok().map(|m| m * 60);
    }
    text.strip_suffix('s').unwrap_or(text).parse().ok()
}

fn number<T: std::str::FromStr>(value: Option<&String>, flag: &str) -> Result<T, String> {
    value
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("{flag} needs a number"))
}

fn next_path(rest: &mut std::slice::Iter<'_, String>, flag: &str) -> Result<PathBuf, String> {
    rest.next()
        .map(PathBuf::from)
        .ok_or_else(|| format!("run: {flag} needs a FILE"))
}

struct RunArgs {
    target: String,
    dir: PathBuf,
    env_name: Option<String>,
    bail: bool,
    junit: Option<PathBuf>,
    html: Option<PathBuf>,
    summary: Option<PathBuf>,
    data: Option<PathBuf>,
    iterations: Option<usize>,
    delay_ms: u64,
    retries: u32,
    update_snapshots: bool,
}

fn parse_run(args: &[String]) -> Result<RunArgs, String> {
    let mut out = RunArgs {
        target: String::new(),
        dir: PathBuf::from("."),
        env_name: None,
        bail: false,
        junit: None,
        html: None,
        summary: None,
        data: None,
        iterations: None,
        delay_ms: 0,
        retries: 0,
        update_snapshots: false,
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-w" | "--workspace" => out.dir = next_path(&mut rest, "-w")?,
            "-e" | "--env" => {
                out.env_name = Some(rest.next().ok_or("run: -e needs an ENV")?.clone())
            }
            "--bail" => out.bail = true,
            "--junit" => out.junit = Some(next_path(&mut rest, "--junit")?),
            "--html" => out.html = Some(next_path(&mut rest, "--html")?),
            "--summary" => out.summary = Some(next_path(&mut rest, "--summary")?),
            "-d" | "--data" => out.data = Some(next_path(&mut rest, "--data")?),
            "-n" | "--iterations" => {
                out.iterations = Some(number(rest.next(), "run: --iterations")?)
            }
            "--delay" => out.delay_ms = number(rest.next(), "run: --delay")?,
            "--retries" => out.retries = number(rest.next(), "run: --retries")?,
            "--update-snapshots" => out.update_snapshots = true,
            other if !other.starts_with('-') && out.target.is_empty() => {
                out.target = other.replace('\\', "/")
            }
            other => return Err(format!("run: unexpected {other}")),
        }
    }
    Ok(out)
}

fn run_run(args: &[String]) -> ExitCode {
    let options = match parse_run(args) {
        Ok(options) => options,
        Err(message) => return usage_error(&message),
    };
    let dir = &options.dir;
    let workspace = match collection::load_workspace(dir) {
        Ok(ws) => ws,
        Err(e) => return fail(e),
    };
    let environment_id = match &options.env_name {
        Some(name) => match find_environment(dir, name, &Keychain) {
            Ok(env) => Some(env.id),
            Err(e) => return fail(e),
        },
        None => None,
    };
    // A pulpo:// link runs its request, when it points to this workspace.
    let target = if options.target.starts_with(pulpo_core::link::SCHEME) {
        match pulpo_core::link::parse(&options.target) {
            Ok(link) if pulpo_core::link::matches(dir, &link) => link.request,
            Ok(link) => {
                return fail(format!(
                    "the link points to {} ({}), not to this workspace; use -w with its folder",
                    if link.name.is_empty() {
                        "another workspace"
                    } else {
                        &link.name
                    },
                    if link.repo.is_empty() {
                        "no repository"
                    } else {
                        &link.repo
                    },
                ))
            }
            Err(e) => return fail(e),
        }
    } else {
        options.target.clone()
    };
    let requests = run::requests_under(&workspace.tree, &target);
    if requests.is_empty() {
        return fail(format!("nothing to run at '{}'", options.target));
    }
    let rows = match &options.data {
        Some(path) => match data::load_data(path) {
            Ok(rows) if rows.is_empty() => return fail(format!("{}: no rows", path.display())),
            Ok(rows) => rows,
            Err(e) => return fail(e),
        },
        None => Vec::new(),
    };
    // As in Postman: one iteration per data row unless told otherwise; past the last row,
    // the last row repeats.
    let iterations = options.iterations.unwrap_or(rows.len()).max(1);
    let mut session = match run::Session::open(dir, environment_id.as_deref(), &Keychain, true) {
        Ok(session) => session,
        Err(e) => return fail(e),
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return fail(format!("could not start the runtime: {e}")),
    };

    let mut reports = Vec::new();
    let mut first = true;
    'run: for iteration in 0..iterations {
        if iterations > 1 {
            println!("\nIteration {}/{iterations}", iteration + 1);
        }
        let run_options = run::RunOptions {
            iteration,
            iterations,
            data: rows
                .get(iteration.min(rows.len().saturating_sub(1)))
                .cloned()
                .unwrap_or_default(),
            retries: options.retries,
            dataset: None,
            update_snapshots: options.update_snapshots,
        };
        for entry in &requests {
            if !first && options.delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(options.delay_ms));
            }
            first = false;
            let mut report = runtime.block_on(run::run_in(dir, entry, &mut session, &run_options));
            report.logs.extend(session.save_tokens(dir, &Keychain));
            print_report(&report);
            let failed = !report.passed();
            reports.push(report);
            if failed && options.bail {
                break 'run;
            }
        }
    }
    let t = report::totals(&reports);
    println!(
        "\n{} requests: {} passed, {} failed · tests: {} passed, {} failed",
        t.requests, t.passed, t.failed, t.tests_passed, t.tests_failed
    );
    let outputs = [
        (
            &options.junit,
            "JUnit report",
            report::junit_xml(&workspace.name, &reports),
        ),
        (
            &options.html,
            "HTML report",
            report::html_report(&workspace.name, &reports, &report::now()),
        ),
        (
            &options.summary,
            "Summary",
            report::markdown_summary(&workspace.name, &reports),
        ),
    ];
    for (path, what, content) in outputs {
        if let Some(path) = path {
            if let Err(e) = std::fs::write(path, content) {
                return fail(format!("{}: {e}", path.display()));
            }
            println!("{what} written to {}", path.display());
        }
    }
    if t.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run_load(args: &[String]) -> ExitCode {
    let mut target = String::new();
    let mut dir = PathBuf::from(".");
    let mut env_name: Option<String> = None;
    let mut options = load::LoadOptions {
        users: 10,
        duration_secs: 30,
        ramp_up_secs: 0,
        data: Vec::new(),
    };
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let parsed: Result<(), String> = match arg.as_str() {
            "-w" | "--workspace" => rest
                .next()
                .map(|d| dir = PathBuf::from(d))
                .ok_or_else(|| "load: -w needs a DIR".into()),
            "-e" | "--env" => rest
                .next()
                .map(|e| env_name = Some(e.clone()))
                .ok_or_else(|| "load: -e needs an ENV".into()),
            "-u" | "--users" => number(rest.next(), "load: --users").map(|n| options.users = n),
            "-d" | "--duration" => rest
                .next()
                .and_then(|d| parse_seconds(d))
                .map(|s| options.duration_secs = s)
                .ok_or_else(|| "load: --duration needs seconds (30, 30s or 2m)".into()),
            "--data" => match rest.next().map(|p| data::load_data(Path::new(p))) {
                Some(Ok(rows)) => {
                    options.data = rows;
                    Ok(())
                }
                Some(Err(e)) => return fail(e),
                None => Err("load: --data needs a FILE".into()),
            },
            "--ramp-up" => rest
                .next()
                .and_then(|d| parse_seconds(d))
                .map(|s| options.ramp_up_secs = s)
                .ok_or_else(|| "load: --ramp-up needs seconds".into()),
            other if !other.starts_with('-') && target.is_empty() => {
                target = other.replace('\\', "/");
                Ok(())
            }
            other => Err(format!("load: unexpected {other}")),
        };
        if let Err(message) = parsed {
            return usage_error(&message);
        }
    }
    if options.users == 0 || options.users > load::MAX_USERS {
        return usage_error(&format!("load: --users goes from 1 to {}", load::MAX_USERS));
    }
    let workspace = match collection::load_workspace(&dir) {
        Ok(ws) => ws,
        Err(e) => return fail(e),
    };
    let environment_id = match &env_name {
        Some(name) => match find_environment(&dir, name, &Keychain) {
            Ok(env) => Some(env.id),
            Err(e) => return fail(e),
        },
        None => None,
    };
    let requests = run::requests_under(&workspace.tree, &target);
    if requests.is_empty() {
        return fail(format!("nothing to run at '{target}'"));
    }
    let session = match run::Session::open(&dir, environment_id.as_deref(), &Keychain, false) {
        Ok(session) => session,
        Err(e) => return fail(e),
    };
    println!(
        "Load test: {} users, {} s, {} request(s) each loop",
        options.users,
        options.duration_secs,
        requests.len()
    );
    let last = std::sync::Mutex::new(u64::MAX);
    let summary = load::run_load(
        &dir,
        &requests,
        &session,
        &options,
        Default::default(),
        &|p: load::LoadProgress| {
            let mut last = last.lock().unwrap();
            if *last != p.elapsed_secs {
                *last = p.elapsed_secs;
                eprint!(
                    "\r  {:>3} s · {} done · {} failed   ",
                    p.elapsed_secs, p.done, p.failed
                );
            }
        },
    );
    eprintln!();
    let summary = match summary {
        Ok(summary) => summary,
        Err(e) => return fail(e),
    };
    print_load(&summary);
    if summary.total.failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn print_load(summary: &load::LoadSummary) {
    println!(
        "\n{:<32} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>8}",
        "Request", "count", "failed", "avg", "p50", "p90", "p95", "p99", "req/s"
    );
    for s in summary
        .requests
        .iter()
        .chain(std::iter::once(&summary.total))
    {
        let name: String = s.name.chars().take(32).collect();
        println!(
            "{name:<32} {:>7} {:>7} {:>5}ms {:>5}ms {:>5}ms {:>5}ms {:>5}ms {:>8}",
            s.count, s.failed, s.avg_ms, s.p50_ms, s.p90_ms, s.p95_ms, s.p99_ms, s.per_second
        );
    }
    for error in &summary.errors {
        println!("  ! {error}");
    }
}

fn print_report(report: &RunReport) {
    let mark = if report.passed() { "✓" } else { "✗" };
    match (&report.response, &report.error) {
        (Some(r), _) => println!(
            "{mark} {}  {} {} · {} ms{}",
            report.name,
            r.status,
            r.status_text,
            r.duration_ms,
            if report.attempts > 1 {
                format!(" · {} attempts", report.attempts)
            } else {
                String::new()
            }
        ),
        (None, Some(e)) => println!("{mark} {}  {e}", report.name),
        (None, None) => println!("{mark} {}", report.name),
    }
    for test in &report.tests {
        match &test.error {
            None => println!("    ✓ {}", test.name),
            Some(error) => println!("    ✗ {}: {error}", test.name),
        }
    }
    for error in &report.script_errors {
        println!("    ! {error}");
    }
    for line in &report.logs {
        println!("    > {line}");
    }
}

struct SendOptions {
    request: HttpRequest,
    include_headers: bool,
    workspace: Option<PathBuf>,
    environment: Option<String>,
}

fn parse_send(args: &[String]) -> Result<SendOptions, String> {
    let method: HttpMethod = args
        .first()
        .ok_or("send: missing METHOD")?
        .parse()
        .map_err(|e| format!("send: {e}"))?;
    let url = args.get(1).ok_or("send: missing URL")?;
    let mut options = SendOptions {
        request: HttpRequest::new(method, url.clone()),
        include_headers: false,
        workspace: None,
        environment: None,
    };
    let mut rest = args[2..].iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "-H" | "--header" => {
                let raw = rest.next().ok_or("send: -H needs 'Name: value'")?;
                let (name, value) = raw
                    .split_once(':')
                    .ok_or_else(|| format!("send: header must be 'Name: value', got '{raw}'"))?;
                options
                    .request
                    .headers
                    .push(Header::new(name.trim(), value.trim()));
            }
            "-d" | "--data" => {
                options.request.body = Some(rest.next().ok_or("send: -d needs a body")?.clone());
            }
            "-i" | "--include" => options.include_headers = true,
            "-w" | "--workspace" => {
                options.workspace = Some(PathBuf::from(rest.next().ok_or("send: -w needs a DIR")?));
            }
            "-e" | "--env" => {
                options.environment = Some(rest.next().ok_or("send: -e needs an ENV")?.clone());
            }
            other => return Err(format!("send: unknown option {other}")),
        }
    }
    if options.environment.is_some() && options.workspace.is_none() {
        options.workspace = Some(PathBuf::from("."));
    }
    Ok(options)
}

fn run_send(options: &SendOptions) -> ExitCode {
    let vars = match (&options.workspace, &options.environment) {
        (Some(dir), Some(name)) => {
            match find_environment(dir, name, &Keychain).and_then(|env| {
                environment::variables_for(dir, &env.id, &Keychain).map_err(|e| e.to_string())
            }) {
                Ok(vars) => vars,
                Err(e) => return fail(e),
            }
        }
        _ => Variables::new(),
    };
    let request = match variables::resolve_request(&options.request, &vars) {
        Ok(request) => request,
        Err(missing) => return fail(format!("unresolved variables: {}", missing.join(", "))),
    };

    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return fail(format!("could not start the runtime: {e}")),
    };
    match runtime.block_on(http::send(&request)) {
        Ok(response) => {
            if options.include_headers {
                println!(
                    "{} {} {}",
                    response.http_version, response.status, response.status_text
                );
                for header in &response.headers {
                    println!("{}: {}", header.name, header.value);
                }
                println!();
            }
            println!("{}", response.body);
            eprintln!(
                "{} {} · {} ms · {} B",
                response.status, response.status_text, response.duration_ms, response.size_bytes
            );
            if response.status >= 400 {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_a_full_send_command() {
        let options = parse_send(&args(&[
            "post",
            "{{base}}/orders",
            "-H",
            "X-Tenant-ID: test",
            "-d",
            "{}",
            "-i",
            "-e",
            "Local",
        ]))
        .unwrap();
        assert_eq!(options.request.method, HttpMethod::Post);
        assert_eq!(options.request.url, "{{base}}/orders");
        assert_eq!(
            options.request.headers,
            vec![Header::new("X-Tenant-ID", "test")]
        );
        assert_eq!(options.request.body.as_deref(), Some("{}"));
        assert!(options.include_headers);
        assert_eq!(options.environment.as_deref(), Some("Local"));
        assert_eq!(options.workspace, Some(PathBuf::from(".")));
    }

    #[test]
    fn parses_run_options() {
        let options = parse_run(&args(&[
            "orders",
            "-d",
            "users.csv",
            "-n",
            "3",
            "--delay",
            "50",
            "--retries",
            "2",
            "--html",
            "r.html",
            "--update-snapshots",
        ]))
        .unwrap();
        assert_eq!(options.target, "orders");
        assert_eq!(options.data, Some(PathBuf::from("users.csv")));
        assert_eq!(
            (options.iterations, options.delay_ms, options.retries),
            (Some(3), 50, 2)
        );
        assert!(options.update_snapshots);
        assert!(parse_run(&args(&["--retries", "x"])).is_err());
        assert_eq!(parse_seconds("2m"), Some(120));
        assert_eq!(parse_seconds("45s"), Some(45));
        assert_eq!(parse_seconds("45"), Some(45));
        assert_eq!(parse_seconds("x"), None);
    }

    #[test]
    fn rejects_headers_without_colon() {
        assert!(parse_send(&args(&["GET", "http://x", "-H", "broken"])).is_err());
    }

    #[test]
    fn rejects_unknown_methods() {
        assert!(parse_send(&args(&["FETCH", "http://x"])).is_err());
    }

    #[test]
    fn finds_environments_by_name_or_file() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/jsonplaceholder");
        let store = environment::MemoryStore::default();
        assert_eq!(
            find_environment(&example, "public", &store).unwrap().name,
            "Public"
        );
        assert_eq!(
            find_environment(&example, "environments/public.yaml", &store)
                .unwrap()
                .name,
            "Public"
        );
        assert!(find_environment(&example, "prod", &store)
            .unwrap_err()
            .contains("Public"));
    }
}
