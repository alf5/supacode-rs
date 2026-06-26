//! The `supacode` CLI. Talks to a running Supacode app over its Unix control
//! socket: most subcommands build a `supacode://` deeplink and send it as a
//! mutating Command; `list` sends a read-only Query. Ported from `supacode-cli/`
//! (porting spec 10).

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use supacode_core::deeplink::{Deeplink, DeeplinkSettingsSection, WorktreeAction};
use supacode_core::{RepositoryId, WorktreeId};
use supacode_ipc::{build_deeplink, discovery, SocketClient, SocketRequest, SocketResponse};

#[derive(Parser)]
#[command(name = "supacode", version, about = "Control a running Supacode app from the terminal")]
struct Cli {
    /// Override the control socket path (default: $SUPACODE_SOCKET_PATH or the
    /// first live socket under the runtime dir).
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Bring the app to the foreground (`supacode://open`).
    Open,
    /// Open the in-app CLI/deeplink reference pane (`supacode://help`).
    Reference,
    /// List the discovered live app sockets.
    Sockets,
    /// Send a raw `supacode://…` deeplink.
    Deeplink {
        /// The full deeplink URL.
        url: String,
    },
    /// Open settings, optionally to a section.
    Settings {
        /// general|notifications|worktrees|developer|shortcuts|scripts|updates|github
        section: Option<String>,
    },
    /// Repository commands.
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Worktree commands: `supacode worktree <id> <action>`.
    Worktree {
        /// The worktree id (its working-directory path, or remote authority+path).
        id: String,
        #[command(subcommand)]
        action: WorktreeCmd,
    },
    /// Query the app for tabular data.
    List {
        /// repos|worktrees|tabs|surfaces|scripts
        resource: String,
        /// Optional `key=value` filter params.
        #[arg(long = "param", value_parser = parse_kv)]
        params: Vec<(String, String)>,
    },
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Add/open a repository by absolute path.
    Open {
        /// Absolute path to the repository root.
        path: String,
    },
    /// Create a new worktree in a repository.
    New {
        /// The repository id.
        repository_id: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        fetch: bool,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        location: Option<String>,
    },
}

#[derive(Subcommand)]
enum WorktreeCmd {
    Select,
    Run,
    Stop,
    Archive,
    Unarchive,
    Delete,
    Pin,
    Unpin,
    /// Open a new terminal tab, optionally typing `input`.
    NewTab {
        #[arg(long)]
        input: Option<String>,
    },
}

fn parse_kv(s: &str) -> std::result::Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .ok_or_else(|| format!("expected key=value, got {s:?}"))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("supacode: failed to start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("supacode: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    // `sockets` is a local-only command (no app round-trip).
    if let Command::Sockets = cli.command {
        return print_sockets();
    }

    let request = build_request(&cli.command)?;
    let socket = resolve_socket(cli.socket)?;
    let response = SocketClient::send_request(&socket, &request)
        .await
        .with_context(|| format!("talking to {}", socket.display()))?;
    print_response(&response);
    match response {
        SocketResponse::CommandResult { ok: false, .. } => {
            Err(anyhow!("command was rejected by the app"))
        }
        _ => Ok(()),
    }
}

fn build_request(command: &Command) -> Result<SocketRequest> {
    let deeplink = |d: &Deeplink| SocketRequest::command(build_deeplink(d));
    Ok(match command {
        Command::Open => deeplink(&Deeplink::Open),
        Command::Reference => deeplink(&Deeplink::Help),
        Command::Deeplink { url } => SocketRequest::command(url.clone()),
        Command::Settings { section } => {
            let section = match section {
                Some(s) => Some(
                    DeeplinkSettingsSection::from_raw(s)
                        .ok_or_else(|| anyhow!("unknown settings section: {s}"))?,
                ),
                None => None,
            };
            deeplink(&Deeplink::Settings { section })
        }
        Command::Repo(RepoCommand::Open { path }) => {
            if !path.starts_with('/') {
                return Err(anyhow!("repo path must be absolute"));
            }
            deeplink(&Deeplink::RepoOpen { path: path.clone() })
        }
        Command::Repo(RepoCommand::New {
            repository_id,
            branch,
            base,
            fetch,
            name,
            location,
        }) => deeplink(&Deeplink::RepoWorktreeNew {
            repository_id: RepositoryId::new(repository_id.clone()),
            branch: branch.clone(),
            base_ref: base.clone(),
            fetch_origin: *fetch,
            worktree_name: name.clone(),
            worktree_path: location.clone(),
        }),
        Command::Worktree { id, action } => {
            let id = WorktreeId::new(id.clone());
            let action = match action {
                WorktreeCmd::Select => WorktreeAction::Select,
                WorktreeCmd::Run => WorktreeAction::Run,
                WorktreeCmd::Stop => WorktreeAction::Stop,
                WorktreeCmd::Archive => WorktreeAction::Archive,
                WorktreeCmd::Unarchive => WorktreeAction::Unarchive,
                WorktreeCmd::Delete => WorktreeAction::Delete,
                WorktreeCmd::Pin => WorktreeAction::Pin,
                WorktreeCmd::Unpin => WorktreeAction::Unpin,
                WorktreeCmd::NewTab { input } => WorktreeAction::TabNew {
                    input: input.clone(),
                    id: None,
                },
            };
            deeplink(&Deeplink::Worktree { id, action })
        }
        Command::List { resource, params } => {
            let mut req = SocketRequest::query(resource.clone());
            for (k, v) in params {
                req = req.with_param(k, v);
            }
            req
        }
        Command::Sockets => unreachable!("handled earlier"),
    })
}

fn resolve_socket(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    if let Some(p) = discovery::from_environment() {
        return Ok(p);
    }
    let live: Vec<PathBuf> = discovery::list_all()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| discovery::is_alive(p))
        .collect();
    live.into_iter()
        .next()
        .ok_or_else(|| anyhow!("Supacode does not appear to be running (no live socket found)"))
}

fn print_sockets() -> Result<()> {
    let all = discovery::list_all().unwrap_or_default();
    if all.is_empty() {
        println!("(no Supacode sockets found)");
        return Ok(());
    }
    for path in all {
        let state = if discovery::is_alive(&path) { "live" } else { "stale" };
        println!("{:<5} {}", state, path.display());
    }
    Ok(())
}

fn print_response(response: &SocketResponse) {
    match response {
        SocketResponse::CommandResult { ok: true, .. } => println!("ok"),
        SocketResponse::CommandResult { ok: false, error } => {
            eprintln!("error: {}", error.as_deref().unwrap_or("command failed"));
        }
        SocketResponse::QueryResult { data, .. } => {
            // Pretty-print the tabular rows as aligned columns.
            if data.is_empty() {
                println!("(no rows)");
                return;
            }
            let mut columns: Vec<String> = Vec::new();
            for row in data {
                for key in row.keys() {
                    if !columns.contains(key) {
                        columns.push(key.clone());
                    }
                }
            }
            println!("{}", columns.join("\t"));
            for row in data {
                let line: Vec<String> = columns
                    .iter()
                    .map(|c| row.get(c).cloned().unwrap_or_default())
                    .collect();
                println!("{}", line.join("\t"));
            }
        }
    }
}
