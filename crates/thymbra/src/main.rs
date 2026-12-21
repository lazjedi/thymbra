//! `thymbra`: the CLI and the daemon (ADR-014, ADR-017,
//! `docs/spec/interfaces.md`).
//!
//! Read-only commands ask the daemon if it runs, else read the files.
//! Commands that start or advance a run start the daemon if needed and go
//! through it, so a run that waits for a person is never left without an
//! owner. Management commands work on the files and tell a running daemon.

mod approval;
mod connect;
mod daemon_log;
mod install;
mod local;
mod notifications;
mod os_notify;
mod plugin;
mod render;
mod secret;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand, ValueEnum};
use indexmap::IndexMap;
use jiff::Timestamp;
use thymbra_core::approvals::{self, ApprovalStore};
use thymbra_core::clock::SystemClock;
use thymbra_core::engine;
use thymbra_core::runlog::Resolution;
use thymbra_core::settings::UserSettings;
use thymbra_core::workspace::{LockError, Workspace};
use thymbra_faces::daemon::{self, DaemonError};
use thymbra_faces::http;
use thymbra_faces::logfile;
use thymbra_faces::mcp;
use thymbra_faces::protocol::{
    Call, DaemonStatus, ProcedureInfo, Reindexed, RunInfo, RunPage, Started, VERSION,
};
use thymbra_faces::read;

#[derive(Debug, Parser)]
#[command(
    name = "thymbra",
    version,
    about = "Markdown procedures on a schedule, run by a person, an agent or a plugin"
)]
struct Cli {
    /// The workspace folder. Default: the nearest folder with a thymbra.toml,
    /// from the current folder up
    #[arg(long, global = true, env = "THYMBRA_WORKSPACE", value_name = "DIR")]
    workspace: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Create a workspace: thymbra.toml, procedures/, runs/, plugins/, .gitignore
    Init {
        /// Default: the current folder
        dir: Option<PathBuf>,
    },
    /// Create the procedure file procedures/<ID>.md
    New {
        id: String,
        /// The procedure's title, its `# ` heading. Default: from the id
        #[arg(long)]
        title: Option<String>,
    },
    /// Check procedure files; exit non-zero if any has errors
    Validate {
        /// A procedure file or folder. Default: every procedure
        path: Option<PathBuf>,
    },
    /// List procedures with their state and next run
    List,
    /// Start a run of a procedure
    Run {
        procedure: String,
        /// An input value; repeat for more inputs
        #[arg(long = "input", short = 'i', value_name = "NAME=VALUE", value_parser = parse_input)]
        inputs: Vec<(String, String)>,
    },
    /// List runs: the newest 50, with the newest at the bottom
    Runs {
        #[arg(long, value_name = "ID")]
        procedure: Option<String>,
        /// pending, running, waiting, succeeded, failed, cancelled or skipped;
        /// several comma-separated
        #[arg(long, value_name = "STATUS")]
        status: Option<String>,
        /// How many of the newest runs to show
        #[arg(short = 'n', long, default_value_t = read::DEFAULT_LIMIT)]
        limit: usize,
        /// Show every run
        #[arg(long, conflicts_with = "limit")]
        all: bool,
    },
    /// Show a run's steps, outputs and events
    Show {
        /// A run id or the start of one
        run: String,
    },
    /// Approve what a step waits for: its plan, more calls, a gate, or one
    /// attempt of an untrusted plugin
    Approve { run: String, step: String },
    /// Reject what a step waits for: its plan, more calls, a gate, or one
    /// attempt of an untrusted plugin
    Reject { run: String, step: String },
    /// Approve a procedure's capabilities; its waiting runs continue
    ApproveProcedure { id: String },
    /// Finish a human step
    Complete {
        run: String,
        step: String,
        /// One of the step's `choice` options
        #[arg(long)]
        choice: Option<String>,
    },
    /// Decide what happens to an interrupted step
    Resolve {
        run: String,
        step: String,
        resolution: ResolutionArg,
    },
    /// Cancel a run
    Cancel { run: String },
    /// Set, list and remove secrets (values are never printed)
    Secret {
        #[command(subcommand)]
        action: SecretCmd,
    },
    /// Show and change your OS notifications, and send a test message
    Notifications {
        #[command(subcommand)]
        action: Option<NotificationsCmd>,
    },
    /// Show this workspace's procedure approvals and stored plans, or take one back
    Approvals {
        /// Print the list as JSON, for the desktop app
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<ApprovalsCmd>,
    },
    /// Install, list, trust and remove external plugins
    Plugin {
        #[command(subcommand)]
        action: PluginCmd,
    },
    /// Serve MCP on stdin and stdout for an agent client (starts the daemon)
    Mcp,
    /// Control the background core of the workspace
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
}

#[derive(Debug, Subcommand)]
enum SecretCmd {
    /// Set a secret. The value is asked for without echo, or read from stdin
    Set { name: String },
    /// List the secrets' names and where their values are
    List,
    /// Remove a secret and its value
    Rm { name: String },
}

#[derive(Debug, Subcommand)]
enum NotificationsCmd {
    /// Show OS notifications (for every workspace)
    On,
    /// Show none at all
    Off,
    /// Which run changes give one: a list of waiting, failed, succeeded,
    /// cancelled (e.g. `waiting,failed`), or `none`
    Events { list: String },
    /// Send a test notification through the daemon (starts it)
    Test {
        /// To the workspace's webhook instead
        #[arg(long)]
        webhook: bool,
    },
}

#[derive(Debug, Subcommand)]
enum PluginCmd {
    /// Copy a plugin folder to plugins/<id>/
    Add {
        /// A folder with a thymbra-plugin.toml
        path: PathBuf,
        /// Trust it right away, without asking
        #[arg(long, conflicts_with = "dry_run")]
        trust: bool,
        /// Check the folder and show what would be installed; copy nothing
        #[arg(long)]
        dry_run: bool,
        /// With --dry-run: print it as JSON
        #[arg(long, requires = "dry_run")]
        json: bool,
    },
    /// List the plugins in plugins/ and whether they are trusted
    List,
    /// Trust a plugin as its folder is now; steps waiting for it continue
    Trust { id: String },
    /// Take back trust in a plugin as its folder is now; its steps wait again
    Untrust { id: String },
    /// Remove plugins/<id>/; procedures with its steps become invalid
    Rm {
        id: String,
        /// Do not ask first
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ApprovalsCmd {
    /// Take back a procedure's approval, which cancels its open runs; with
    /// --plan, forget that step's stored plan instead
    Revoke {
        procedure: String,
        /// The step whose stored plan (plan_approval: once) to forget
        #[arg(long)]
        plan: Option<String>,
        /// Cancel the open runs without asking
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonCmd {
    /// Start the daemon in the background
    Start,
    /// Stop the daemon; running steps are interrupted
    Stop,
    /// Show whether the daemon runs and whether it starts at login
    Status {
        /// Print it as JSON, for the desktop app
        #[arg(long)]
        json: bool,
    },
    /// Run the daemon in the foreground (what `start` runs in the background)
    Run,
    /// Start the daemon at login (launchd, systemd user unit, Task Scheduler)
    Install {
        /// Print what would be written and run; change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Stop starting the daemon at login
    Uninstall {
        /// Print what would be removed; change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Build the run index (.thymbra/index.sqlite) again from the run logs
    Reindex,
    /// Show the daemon's log (.thymbra/daemon.log), empty it, or set how much is kept
    Log {
        /// How many of the last lines to show
        #[arg(short = 'n', long, default_value_t = 200)]
        lines: usize,
        /// Print them as JSON, for the desktop app
        #[arg(long)]
        json: bool,
        /// With --json: only the lines after the `cursor` of an earlier answer
        #[arg(long, requires = "json", value_name = "CURSOR")]
        after: Option<String>,
        /// Empty the log and remove its older file
        #[arg(long, conflicts_with_all = ["json", "keep"])]
        clear: bool,
        /// The most MB the log may take (1 to 100); the previous file is kept
        /// too. For every workspace
        #[arg(long, value_name = "MB", conflicts_with = "json")]
        keep: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ResolutionArg {
    /// Run the step again
    Retry,
    /// Count the step as succeeded
    MarkDone,
    /// Cancel the whole run
    CancelRun,
}

impl From<ResolutionArg> for Resolution {
    fn from(r: ResolutionArg) -> Resolution {
        match r {
            ResolutionArg::Retry => Resolution::Retry,
            ResolutionArg::MarkDone => Resolution::MarkDone,
            ResolutionArg::CancelRun => Resolution::CancelRun,
        }
    }
}

fn parse_input(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.into(), v.into())),
        _ => Err(format!("expected NAME=VALUE, found `{s}`")),
    }
}

/// `daemon run` exits with this when another core holds the workspace lock,
/// so a CLI that started it knows another daemon won the race.
pub const EXIT_LOCK_HELD: u8 = 3;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: cannot start: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    if let Cmd::Init { dir } = &cli.command {
        let dir = match dir.as_ref().or(cli.workspace.as_ref()) {
            Some(d) => std::path::absolute(d)?,
            None => std::env::current_dir()?,
        };
        local::init(&dir)?;
        return Ok(ExitCode::SUCCESS);
    }
    // Secrets belong to the user, not to a workspace.
    if let Cmd::Secret { action } = &cli.command {
        match action {
            SecretCmd::Set { name } => secret::set(name)?,
            SecretCmd::List => print!("{}", secret::list()?),
            SecretCmd::Rm { name } => secret::remove(name)?,
        }
        return Ok(ExitCode::SUCCESS);
    }
    // Notification settings are the user's too; only a test needs the
    // workspace's daemon.
    if let Cmd::Notifications { action } = &cli.command {
        match action {
            None => {
                let ws = match cli.workspace {
                    Some(d) => Some(open_workspace(Some(d))?),
                    None => Workspace::find(&std::env::current_dir()?).ok(),
                };
                print!("{}", notifications::show(ws.as_ref())?);
            }
            Some(NotificationsCmd::On) => notifications::turn(true)?,
            Some(NotificationsCmd::Off) => notifications::turn(false)?,
            Some(NotificationsCmd::Events { list }) => notifications::events(list)?,
            Some(NotificationsCmd::Test { webhook }) => {
                let ws = open_workspace(cli.workspace)?;
                notifications::test(&ws, *webhook).await?;
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    let ws = open_workspace(cli.workspace)?;
    match cli.command {
        Cmd::Init { .. } | Cmd::Secret { .. } | Cmd::Notifications { .. } => {
            unreachable!("handled above")
        }
        Cmd::New { id, title } => {
            let path = local::new_procedure(&ws, &id, title.as_deref())?;
            println!("Created {}", path.display());
            notify_reload(&ws).await;
        }
        Cmd::Validate { path } => {
            let ok = local::validate(&ws, path.as_deref())?;
            warn_if_not_running(&ws).await;
            if !ok {
                return Ok(ExitCode::FAILURE);
            }
        }
        Cmd::List => {
            let list: Vec<ProcedureInfo> = match connect::existing(&ws).await? {
                Some(mut c) => c.call(Call::ListProcedures).await?,
                None => read::procedures(
                    &ws,
                    &read::local_index(&ws),
                    &approvals(&ws)?,
                    Timestamp::now(),
                )?,
            };
            print!("{}", render::procedures(&list));
            warn_if_not_running(&ws).await;
        }
        Cmd::Runs {
            procedure,
            status,
            limit,
            all,
        } => {
            let limit = if all { 0 } else { limit };
            let page: RunPage = match connect::existing(&ws).await? {
                Some(mut c) => {
                    c.call(Call::ListRuns {
                        procedure,
                        status,
                        since: None,
                        before: None,
                        limit: Some(limit),
                    })
                    .await?
                }
                None => {
                    let q = read::run_query(procedure, status.as_deref(), None, None, Some(limit))
                        .map_err(anyhow::Error::msg)?;
                    read::runs(&read::local_index(&ws), &q).map_err(anyhow::Error::msg)?
                }
            };
            print!("{}", render::runs(&page));
        }
        Cmd::Show { run } => {
            let info: RunInfo = match connect::existing(&ws).await? {
                Some(mut c) => c.call(Call::GetRun { run }).await?,
                None => read::run(&read::local_index(&ws), &run)?,
            };
            print!("{}", render::run(&info, ws.root()));
        }
        Cmd::Run { procedure, inputs } => {
            let inputs: IndexMap<String, String> = inputs.into_iter().collect();
            let mut c = connect::ensure(&ws).await?;
            let started: Started = c
                .call(Call::StartRun {
                    procedure: procedure.clone(),
                    inputs,
                })
                .await?;
            println!("Started run {}", started.run_id);
            if started.awaiting_procedure_approval {
                println!(
                    "It waits until the procedure's capabilities are approved: thymbra approve-procedure {procedure}"
                );
            }
        }
        Cmd::Approve { run, step } => {
            let mut c = connect::ensure(&ws).await?;
            // What the step waits for, to show what was approved.
            let before: RunInfo = c.call(Call::GetRun { run: run.clone() }).await?;
            let () = c
                .call(Call::Approve {
                    run,
                    step: step.clone(),
                })
                .await?;
            let st = before.steps.iter().find(|s| s.id == step);
            print!("{}", render::approved_step(st, &step));
        }
        Cmd::Reject { run, step } => {
            let mut c = connect::ensure(&ws).await?;
            let () = c
                .call(Call::Reject {
                    run,
                    step: step.clone(),
                })
                .await?;
            println!("Rejected `{step}`");
        }
        Cmd::Complete { run, step, choice } => {
            let mut c = connect::ensure(&ws).await?;
            let () = c
                .call(Call::Complete {
                    run,
                    step: step.clone(),
                    choice,
                })
                .await?;
            println!("Completed `{step}`");
        }
        Cmd::Resolve {
            run,
            step,
            resolution,
        } => {
            let mut c = connect::ensure(&ws).await?;
            let () = c
                .call(Call::Resolve {
                    run,
                    step: step.clone(),
                    resolution: resolution.into(),
                })
                .await?;
            println!("Resolved `{step}`");
        }
        Cmd::Cancel { run } => {
            let mut c = connect::ensure(&ws).await?;
            let () = c.call(Call::Cancel { run }).await?;
            println!("Cancelled");
        }
        Cmd::ApproveProcedure { id } => approve_procedure(&ws, &id).await?,
        Cmd::Approvals { json, action } => match action {
            None => print!("{}", approval::show(&ws, json)?),
            Some(ApprovalsCmd::Revoke {
                procedure,
                plan,
                yes,
            }) => approval::revoke(&ws, &procedure, plan.as_deref(), yes).await?,
        },
        Cmd::Plugin { action } => match action {
            PluginCmd::Add {
                path,
                dry_run: true,
                json,
                ..
            } => print!("{}", plugin::check(&ws, &path, json)?),
            PluginCmd::Add { path, trust, .. } => plugin::add(&ws, &path, trust).await?,
            PluginCmd::List => print!("{}", plugin::list(&ws)?),
            PluginCmd::Trust { id } => plugin::trust(&ws, &id).await?,
            PluginCmd::Untrust { id } => plugin::untrust(&ws, &id)?,
            PluginCmd::Rm { id, yes } => plugin::remove(&ws, &id, yes).await?,
        },
        Cmd::Mcp => serve_mcp(ws).await?,
        Cmd::Daemon { action } => return daemon_command(ws, action).await,
    }
    Ok(ExitCode::SUCCESS)
}

fn open_workspace(dir: Option<PathBuf>) -> anyhow::Result<Workspace> {
    Ok(match dir {
        Some(d) => Workspace::open(std::path::absolute(d)?)?,
        None => Workspace::find(&std::env::current_dir()?)?,
    })
}

fn approvals(ws: &Workspace) -> anyhow::Result<ApprovalStore> {
    Ok(ApprovalStore::for_workspace(ws.root())?)
}

/// Approves the procedure's capabilities: through the daemon if it runs (its
/// waiting runs continue), else in the user config folder directly.
async fn approve_procedure(ws: &Workspace, id: &str) -> anyhow::Result<()> {
    let set = ws.load_procedures()?;
    let Some(p) = set.get(id) else {
        bail!("no valid procedure `{id}`; see `thymbra validate`");
    };
    match connect::existing(ws).await? {
        Some(mut c) => {
            let () = c.call(Call::ApproveProcedure { id: id.into() }).await?;
        }
        None => approvals(ws)?.approve(p, Timestamp::now())?,
    }
    print!("{}", render::approved(p));
    Ok(())
}

/// Tells a running daemon to read `procedures/` now.
async fn notify_reload(ws: &Workspace) {
    if let Ok(Some(mut c)) = connect::existing(ws).await {
        let _ = c.call::<()>(Call::Reload).await;
    }
}

/// ADR-017: say so when scheduled procedures are not running.
async fn warn_if_not_running(ws: &Workspace) {
    let running = matches!(connect::existing(ws).await, Ok(Some(_)));
    let scheduled = ws
        .load_procedures()
        .is_ok_and(|set| set.valid().any(|p| p.schedule.is_some()));
    if running || !scheduled {
        return;
    }
    if install::registered(ws).is_some() {
        eprintln!(
            "note: the daemon is not running; it starts at your next login, or now with `thymbra daemon start`"
        );
    } else {
        eprintln!(
            "note: the daemon is not running, so scheduled procedures do not run; start it with `thymbra daemon start`, or at every login with `thymbra daemon install`"
        );
    }
}

async fn daemon_command(ws: Workspace, action: DaemonCmd) -> anyhow::Result<ExitCode> {
    match action {
        DaemonCmd::Start => match connect::existing(&ws).await? {
            Some(c) => println!("The daemon is already running (pid {})", c.daemon.pid),
            None => {
                let c = connect::start(&ws).await?;
                println!("Started the daemon (pid {})", c.daemon.pid);
            }
        },
        DaemonCmd::Stop => {
            if connect::stop(&ws).await? {
                println!("Stopped the daemon");
            } else {
                println!("The daemon is not running");
            }
        }
        DaemonCmd::Status { json } => {
            let report = daemon_status(&ws).await?;
            if json {
                println!("{}", report.json());
            } else {
                print!("{}", report.text());
            }
        }
        DaemonCmd::Run => return run_daemon(ws).await,
        DaemonCmd::Install { dry_run } => print!("{}", install::install(&ws, dry_run)?),
        DaemonCmd::Uninstall { dry_run } => print!("{}", install::uninstall(&ws, dry_run)?),
        DaemonCmd::Reindex => {
            let mut c = connect::ensure(&ws).await?;
            let done: Reindexed = c.call(Call::Reindex).await?;
            let s = if done.runs == 1 { "" } else { "s" };
            println!("Rebuilt the run index: {} run{s}", done.runs);
            if done.unreadable > 0 {
                let logs = if done.unreadable == 1 { "log" } else { "logs" };
                println!(
                    "{} run {logs} cannot be read; `thymbra daemon status` names them",
                    done.unreadable
                );
            }
        }
        DaemonCmd::Log {
            lines,
            json,
            after,
            clear,
            keep,
        } => {
            if clear {
                print!("{}", daemon_log::clear(&ws)?);
            } else if let Some(mb) = keep {
                print!("{}", daemon_log::keep(mb)?);
            } else {
                print!("{}", daemon_log::show(&ws, lines, json, after.as_deref())?);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// What `daemon status` says: whether the daemon runs, and whether it
/// starts at login.
#[derive(Debug)]
struct StatusReport {
    /// What a daemon of this version says about itself.
    daemon: Option<DaemonStatus>,
    /// Why there is no `daemon` although something runs: another version,
    /// or a core that holds the lock and does not answer.
    problem: Option<String>,
    /// Where the daemon is registered to start at login.
    starts_at_login: Option<String>,
}

impl StatusReport {
    fn text(&self) -> String {
        let mut out = match (&self.daemon, &self.problem) {
            (Some(s), _) => render::status(s),
            (None, Some(p)) => format!("{p}\n"),
            (None, None) => "The daemon is not running\n".into(),
        };
        match &self.starts_at_login {
            Some(at) => out.push_str(&format!("Starts at login: {at}\n")),
            None => {
                out.push_str("Does not start at login; to change that: thymbra daemon install\n")
            }
        }
        out
    }

    /// For the desktop app's Daemon page (`docs/spec/ui.md`, *Daemon page*).
    /// `linger` says that the entry runs only while the user is logged in
    /// (Linux), so the page can say how to change that.
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "daemon": self.daemon,
            "problem": self.problem,
            "starts_at_login": self.starts_at_login,
            "linger": cfg!(all(unix, not(target_os = "macos"))),
        })
    }
}

/// Whether the daemon runs, what it says about itself, and whether it is
/// registered to start at login.
async fn daemon_status(ws: &Workspace) -> anyhow::Result<StatusReport> {
    let mut report = StatusReport {
        daemon: None,
        problem: None,
        starts_at_login: install::registered(ws),
    };
    match connect::any(ws).await? {
        Some(mut c) if c.compatible() => report.daemon = Some(c.call(Call::Status).await?),
        Some(c) => {
            report.problem = Some(format!(
                "The daemon runs Thymbra {} (pid {}); this is {VERSION}. Restart it: thymbra daemon stop",
                c.daemon.version, c.daemon.pid
            ))
        }
        None if ws.is_locked() => {
            report.problem = Some(format!(
                "The daemon does not answer, but a Thymbra core holds the workspace lock; see {}",
                ws.state_dir().join("daemon.log").display()
            ))
        }
        None => {}
    }
    Ok(report)
}

/// `thymbra mcp` (ADR-018): MCP on the standard streams, each tool call
/// forwarded to the daemon, which is started if none runs. Standard output
/// carries MCP only; errors go to standard error. Ends when the agent client
/// closes standard input.
async fn serve_mcp(ws: Workspace) -> anyhow::Result<()> {
    let first = connect::ensure(&ws).await?;
    // After the daemon went away: the next tool call starts it again.
    let connect: mcp::Connect = Arc::new(move || {
        let ws = ws.clone();
        Box::pin(async move { connect::ensure(&ws).await.map_err(|e| format!("{e:#}")) })
    });
    mcp::Server::with_client(connect, first)
        .serve(tokio::io::stdin(), tokio::io::stdout())
        .await
        .map_err(anyhow::Error::msg)
}

/// The daemon in the foreground, until Ctrl-C, SIGTERM or `daemon stop`.
async fn run_daemon(ws: Workspace) -> anyhow::Result<ExitCode> {
    // The daemon writes its log itself, and keeps it under the user's limit.
    let state = ws.create_state_dir().context("cannot create .thymbra/")?;
    logfile::start(logfile::LogFile::new(&state, UserSettings::default_path()));
    let services = daemon::Services {
        clock: Arc::new(SystemClock),
        approvals: approvals(&ws)?,
        settings: UserSettings::default_path(),
        notifier: Arc::new(os_notify::OsNotifier::for_this_computer()),
        http_token: approvals::config_dir().map(|d| d.join(http::TOKEN_FILE)),
    };
    match daemon::run(ws, services, shutdown_signal()).await {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(DaemonError::Engine(engine::Error::Lock(LockError::Held(_)))) => {
            logfile::write("error: another Thymbra core is running for this workspace");
            Ok(ExitCode::from(EXIT_LOCK_HELD))
        }
        Err(e) => Err(e).context("the daemon stopped"),
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(mut term) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
