//! The command line, defined with clap: every command, its options and help.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
// next_display_order = None lists subcommands alphabetically (TRK-173). It
// is set only on commands that hold subcommands, so each command's own
// options keep the order they are declared in; only the few global options
// here sort too.
#[command(
    name = "tracker",
    version,
    about = "Offline-first personal task tracker",
    next_display_order = None
)]
pub struct Cli {
    /// Emit versioned JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,
    /// Do not send long results to a pager.
    #[arg(long, global = true)]
    pub no_pager: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Capture a pending task.
    Add(AddArgs),
    /// Complete a task.
    Done(IdArgs),
    /// Start a task.
    Start(IdArgs),
    /// Put a task on hold.
    Wait(IdArgs),
    /// Cancel a task.
    Cancel(IdArgs),
    /// Reopen a done or cancelled task.
    Reopen(IdArgs),
    /// Change one or more task fields.
    Edit(EditArgs),
    /// Move open tasks to another project. Each moved task gets a new ID.
    Move(MoveArgs),
    /// Assign tasks to a person: me, a display name, or a share code prefix.
    Assign(AssignArgs),
    /// Remove the assignee of tasks.
    Unassign(UnassignArgs),
    /// Show actionable tasks in rank order.
    Next(NextArgs),
    /// List tasks with optional filters.
    List(ListArgs),
    /// Search task titles and notes.
    Find(FindArgs),
    /// List the labels on tasks, with how many tasks have each.
    Labels(LabelsArgs),
    /// Show full details for one task.
    View(IdArgs),
    /// Show who changed what and when: a task's history, or a project's.
    Activity(ActivityArgs),
    /// Manage task dependencies.
    #[command(subcommand)]
    Dep(DepCommand),
    /// Manage projects; alone, print the project in effect here.
    Project(ProjectArgs),
    /// Administrative operations.
    #[command(subcommand)]
    Admin(AdminCommand),
    /// Inspect or change configuration.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Sync this store with your other devices through a relay.
    #[cfg(feature = "sync")]
    #[command(subcommand)]
    Sync(SyncCommand),
    /// Run sync in the background.
    #[cfg(feature = "sync")]
    #[command(subcommand)]
    Daemon(DaemonCommand),
    /// Share a project with another person, or answer an invitation.
    #[cfg(feature = "sharing")]
    #[command(subcommand)]
    Share(ShareCommand),
    /// Check that Tracker is set up and working, and say what to fix.
    /// Changes nothing.
    Doctor(DoctorArgs),
    /// Print version and commit information.
    Version,
    /// Generate shell completions.
    Completions { shell: Option<CompletionShell> },
    /// Export state or the full operation log.
    Export {
        #[arg(long, value_enum, default_value_t = ExportFormat::State)]
        format: ExportFormat,
    },
    /// Import a state or log export into an empty store.
    Import { path: PathBuf },
    /// Open the terminal UI.
    #[cfg(feature = "tui")]
    Tui,
}

#[derive(Debug, Args)]
pub struct AddArgs {
    pub title: String,
    #[arg(long)]
    pub project: Option<String>,
    #[arg(long)]
    pub due: Option<String>,
    #[arg(long)]
    pub priority: Option<String>,
    #[arg(long = "label")]
    pub labels: Vec<String>,
    #[arg(long, conflicts_with = "edit_notes", allow_hyphen_values = true)]
    pub notes: Option<String>,
    /// Open $EDITOR to write notes.
    #[arg(long)]
    pub edit_notes: bool,
    /// Set recurrence: daily, weekly:mon,wed, monthly:31, or every:3.
    #[arg(long)]
    pub recur: Option<String>,
    /// Tasks that block the new one, comma-separated or repeated. They must be
    /// in the same project; if any is rejected, nothing is added.
    #[arg(long, value_delimiter = ',', value_name = "TASKS")]
    pub deps: Vec<String>,
    /// Assign the task to this person: me, a display name, or a share code
    /// prefix.
    #[arg(long = "for", value_name = "PERSON")]
    pub for_person: Option<String>,
}

#[derive(Debug, Args)]
pub struct AssignArgs {
    /// The tasks to assign.
    #[arg(required = true, value_name = "TASK")]
    pub tasks: Vec<String>,
    /// Who to assign them to: me, a display name, or a share code prefix.
    pub person: String,
}

#[derive(Debug, Args)]
pub struct UnassignArgs {
    /// The tasks to unassign.
    #[arg(required = true, value_name = "TASK")]
    pub tasks: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ActivityArgs {
    /// The task whose history to show. Without it, the project's.
    #[arg(conflicts_with = "project")]
    pub task: Option<String>,
    /// The project whose history to show. Defaults to the project in effect
    /// here, as for add.
    #[arg(long)]
    pub project: Option<String>,
    /// Only the most recent N changes, still oldest first.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub limit: Option<u64>,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Skip the checks that contact the relay.
    #[arg(long)]
    pub offline: bool,
    /// Hide the relay's address and share codes, as for a public bug report.
    #[arg(long)]
    pub redact: bool,
}

#[derive(Debug, Args)]
pub struct IdArgs {
    pub id: String,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    pub id: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    pub notes: Option<String>,
    #[arg(long)]
    pub edit_notes: bool,
    #[arg(long)]
    pub due: Option<String>,
    #[arg(long, conflicts_with = "due")]
    pub clear_due: bool,
    #[arg(long)]
    pub priority: Option<String>,
    #[arg(long, conflicts_with = "priority")]
    pub clear_priority: bool,
    #[arg(long = "label")]
    pub labels: Vec<String>,
    #[arg(long = "unlabel")]
    pub unlabels: Vec<String>,
    #[arg(long)]
    pub position: Option<String>,
    /// Set recurrence: daily, weekly:mon,wed, monthly:31, or every:3.
    #[arg(long)]
    pub recur: Option<String>,
    /// Remove the recurrence rule.
    #[arg(long, conflicts_with = "recur")]
    pub clear_recur: bool,
}

#[derive(Debug, Args)]
pub struct MoveArgs {
    #[arg(required_unless_present = "all_from", conflicts_with = "all_from")]
    pub id: Option<String>,
    /// Move every open task of this project instead of one task.
    #[arg(long, value_name = "PROJECT")]
    pub all_from: Option<String>,
    /// The project to move to.
    #[arg(long)]
    pub project: String,
}

#[derive(Debug, Args)]
pub struct LabelsArgs {
    /// Only labels on this project's tasks. Defaults to default_project if set.
    #[arg(long)]
    pub project: Option<String>,
    /// Every project, even with default_project set.
    #[arg(long, conflicts_with = "project")]
    pub all_projects: bool,
}

#[derive(Debug, Args)]
pub struct FindArgs {
    pub text: String,
    /// Defaults to default_project if set.
    #[arg(long)]
    pub project: Option<String>,
    /// Every project, even with default_project set.
    #[arg(long, conflicts_with = "project")]
    pub all_projects: bool,
    /// Only tasks with this label.
    #[arg(long)]
    pub label: Option<String>,
    /// Order the tasks. Ties are ordered oldest first.
    #[arg(long, value_enum, default_value_t = SortArg::Name)]
    pub sort: SortArg,
    /// Reverse the order. Tasks without a due date or priority stay last.
    #[arg(long)]
    pub reverse: bool,
}

#[derive(Debug, Args)]
pub struct NextArgs {
    #[arg(long)]
    pub explain: bool,
    /// Defaults to default_project if set.
    #[arg(long)]
    pub project: Option<String>,
    /// Every project, even with default_project set.
    #[arg(long, conflicts_with = "project")]
    pub all_projects: bool,
    #[arg(long)]
    pub label: Option<String>,
    /// Only the tasks assigned to this person: me, a display name, or a share
    /// code prefix. Without it, the tasks assigned to me and unassigned ones.
    #[arg(long = "for", value_name = "PERSON")]
    pub for_person: Option<String>,
    /// Every task, whoever it is assigned to.
    #[arg(long, conflicts_with = "for_person")]
    pub everyone: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// Defaults to default_project if set.
    #[arg(long)]
    pub project: Option<String>,
    /// Every project, even with default_project set.
    #[arg(long, conflicts_with = "project")]
    pub all_projects: bool,
    #[arg(long)]
    pub label: Option<String>,
    #[arg(long)]
    pub status: Option<String>,
    #[arg(long)]
    pub due: Option<String>,
    #[arg(long)]
    pub priority: Option<String>,
    /// Only the tasks assigned to this person: me, a display name, or a share
    /// code prefix.
    #[arg(long = "for", value_name = "PERSON")]
    pub for_person: Option<String>,
    /// Order the tasks. Ties are ordered oldest first.
    #[arg(long, value_enum, default_value_t = SortArg::Name)]
    pub sort: SortArg,
    /// Reverse the order. Tasks without a due date or priority stay last.
    #[arg(long)]
    pub reverse: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SortArg {
    /// By name: project key, then number (TRK-9 before TRK-10).
    Name,
    /// Oldest first.
    Created,
    /// Soonest first.
    Due,
    /// Highest first.
    Priority,
    /// Alphabetical, ignoring case.
    Title,
}

impl From<SortArg> for tracker_core::TaskSort {
    fn from(sort: SortArg) -> Self {
        match sort {
            SortArg::Name => Self::Name,
            SortArg::Created => Self::Created,
            SortArg::Due => Self::Due,
            SortArg::Priority => Self::Priority,
            SortArg::Title => Self::Title,
        }
    }
}

#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum DepCommand {
    /// Make a task depend on a blocker.
    Add(DependencyArgs),
    /// List a task's active and dropped dependencies.
    List(IdArgs),
    /// Remove a dependency.
    Remove(DependencyArgs),
}

#[derive(Debug, Args)]
pub struct DependencyArgs {
    pub task: String,
    pub blocker: String,
}

/// `tracker project`: a subcommand, or none to print the project that `add`
/// would use here (TRK-179).
#[derive(Debug, Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: Option<ProjectCommand>,
}

#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum ProjectCommand {
    /// List projects with their keys and open tasks.
    List {
        /// Include archived projects.
        #[arg(long)]
        all: bool,
    },
    /// Add a project.
    Add {
        name: String,
        /// Prefix for task names, such as TRK in TRK-12. Derived from the name if omitted.
        #[arg(long)]
        key: Option<String>,
    },
    /// Print a project's key, the prefix of its task names; with a new key,
    /// change it. Names with the old one still work. Without a project, the
    /// project in effect here.
    Key {
        id: Option<String>,
        key: Option<String>,
    },
    /// Rename a project.
    Rename { id: String, name: String },
    /// Archive a project.
    Archive { id: String },
    /// Set project ranking mode.
    Ranking {
        id: String,
        #[arg(value_enum)]
        mode: RankingModeArg,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RankingModeArg {
    Computed,
    Explicit,
}

#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum AdminCommand {
    /// Drop and replay all derived views.
    Rebuild,
}

#[cfg(feature = "sync")]
#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum DaemonCommand {
    /// Start the daemon in the background.
    Start,
    /// Stop the daemon.
    Stop,
    /// Show whether the daemon is running.
    Status,
    /// Stop the daemon, then start it again.
    Restart,
    /// Write a launchd agent (macOS) or systemd user unit that starts the
    /// daemon at login.
    Install,
    /// Run the daemon in the foreground, as start and the service do.
    #[command(hide = true)]
    Run,
}

#[cfg(feature = "sync")]
#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum SyncCommand {
    /// Create a sync account, or join one with its recovery phrase.
    Enable(SyncEnableArgs),
    /// Sync now, and exit with code 5 if it fails.
    Now,
    /// Stop syncing. Local data, keys and pending changes are kept.
    Disable,
    /// List the account's devices, or remove or retire one.
    Devices(SyncDevicesArgs),
    /// Show whether sync is on, when it last succeeded, and what waits.
    Status,
    /// Restore what the relay lost, or move to another relay with --relay.
    Repair(SyncRepairArgs),
    /// Apply changes held because their device's clock is more than a day
    /// ahead, on this device only.
    Accept,
}

/// `tracker sync devices`: alone, list the devices.
#[cfg(feature = "sync")]
#[derive(Debug, Args)]
pub struct SyncDevicesArgs {
    #[command(subcommand)]
    pub command: Option<DevicesCommand>,
}

#[cfg(feature = "sync")]
#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum DevicesCommand {
    /// Remove another device of the account, with the recovery phrase. It can
    /// no longer sync, and keeps what it already has.
    Remove(DevicesRemoveArgs),
    /// Take this device out of the account, without the phrase. It sends what
    /// it has not sent, stops syncing and keeps its tasks.
    Retire(DevicesRetireArgs),
}

#[cfg(feature = "sync")]
#[derive(Debug, Args)]
pub struct DevicesRemoveArgs {
    /// The device: the start of its ID, or its name, as sync devices shows
    /// them.
    pub device: String,
    /// Read the recovery phrase from one line of standard input.
    #[arg(long)]
    pub phrase_stdin: bool,
}

#[cfg(feature = "sync")]
#[derive(Debug, Args)]
pub struct DevicesRetireArgs {
    /// Retire without asking first; needed without a terminal.
    #[arg(long)]
    pub yes: bool,
}

#[cfg(feature = "sync")]
#[derive(Debug, Args)]
pub struct SyncRepairArgs {
    /// Move to the relay at this HTTPS origin; the store switches to it only
    /// after the repair there succeeds.
    #[arg(long)]
    pub relay: Option<String>,
    /// An invite code, if the relay requires one to create the account again.
    // A base64url code can start with "-" (TRK-233).
    #[arg(long, allow_hyphen_values = true)]
    pub invite: Option<String>,
}

#[cfg(feature = "sync")]
#[derive(Debug, Args)]
pub struct SyncEnableArgs {
    /// The relay's HTTPS origin, such as https://relay.example.
    // The comment is also `--help` text, where a link would show its brackets.
    #[allow(rustdoc::bare_urls)]
    #[arg(long)]
    pub relay: String,
    /// Join an existing account instead of creating one.
    #[arg(long)]
    pub join: bool,
    /// Finish an earlier enable that did not complete, with the recovery
    /// phrase it showed.
    #[arg(long, conflicts_with = "join")]
    pub resume: bool,
    /// Read the recovery phrase from one line of standard input, with --join
    /// or --resume.
    #[arg(long)]
    pub phrase_stdin: bool,
    /// An invite code, if the relay requires one for new accounts.
    // A base64url code can start with "-" (TRK-233).
    #[arg(long, conflicts_with = "join", allow_hyphen_values = true)]
    pub invite: Option<String>,
    /// Where to keep this device's keys: os (Keychain or Secret Service) or
    /// file. The default is file on macOS and os elsewhere.
    #[arg(long, value_name = "BACKEND")]
    pub secret_store: Option<String>,
}

#[cfg(feature = "sharing")]
#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum ShareCommand {
    /// Print your share code, for the person who invites you.
    Id,
    /// Invite the person with this share code to one of your projects.
    Invite {
        project: String,
        /// The share code they gave you.
        code: String,
    },
    /// List invitations to answer, and the ones you sent that wait.
    Invites,
    /// Join the project of an invitation.
    Accept(ShareAcceptArgs),
    /// Decline an invitation.
    Decline {
        /// Its number in share invites.
        number: usize,
    },
    /// List the people of a shared project.
    Members { project: String },
    /// Remove a person from one of your shared projects, or withdraw their
    /// invitation.
    Remove {
        project: String,
        /// Their name, or a share code prefix, as share members shows them.
        person: String,
    },
    /// Stop syncing a project shared with you, on all your devices.
    Leave { project: String },
    /// Sync a project you left again.
    Rejoin { project: String },
    /// Show or change the key a project shared with you has here.
    Alias {
        project: String,
        /// The new key, used only in this store.
        alias: Option<String>,
    },
}

#[cfg(feature = "sharing")]
#[derive(Debug, Args)]
pub struct ShareAcceptArgs {
    /// Its number in share invites.
    pub number: usize,
    /// The share code of the person who invited you, as they gave it to you.
    #[arg(long, value_name = "CODE")]
    pub from: Option<String>,
    /// Accept without checking who sent it.
    #[arg(long, conflicts_with = "from")]
    pub unverified: bool,
}

#[derive(Debug, Subcommand)]
#[command(next_display_order = None)]
pub enum ConfigCommand {
    /// Show effective configuration.
    Show,
    /// Get one configuration value.
    Get { key: String },
    /// Set one configuration value.
    Set { key: String, value: String },
    /// Open configuration in $EDITOR.
    Edit,
    /// Print configuration and database paths.
    Path,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ExportFormat {
    State,
    Log,
}
