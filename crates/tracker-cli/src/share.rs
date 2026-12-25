//! `tracker share`: inviting a person to a project, answering invitations,
//! the people of a shared project, and leaving and rejoining one (sharing
//! design §6.2), and removing a person from one (sharing phase 2 design
//! §7). Every command talks to the relay, except `members` and `alias`,
//! which read only the store.

use anyhow::Context as _;
use tracker_core::ProjectId;
use tracker_store::StorePaths;
use tracker_sync::{
    AcceptError, HttpTransport, IncomingState, InvitationStep, OsRandom, ReceivedInvitation,
    SecretStore, SenderCheck, ShareCode, SharingError, SyncEngine, SyncError,
};

use crate::{
    app::print_json,
    cli::{ShareAcceptArgs, ShareCommand},
    context::{Context, now_ms},
    error::AppError,
    output::{
        InvitationsJson, InvitedJson, JoinedJson, MemberJson, MembersJson, ReceivedInvitationJson,
        RemovedJson, ResultData, SentInvitationJson,
    },
    people,
};

/// Printed by `share id` and `share invite` (sharing design §6.10).
const UPGRADE: &str = "Upgrade Tracker on all of your devices before sharing: an older version stops syncing a shared project until it is upgraded.";
const WHOLE_PROJECT: &str = "They will be able to read the whole project, including its history.";
const WITHDRAWAL: &str = "tracker share remove withdraws an invitation.";
/// Printed by `share remove` (sharing phase 2 design §5.9).
const REMOVE_UPGRADE: &str = "Everyone in the project must upgrade Tracker on all of their devices: an older version stops syncing the project after a removal until it is upgraded.";
/// Shown for a name another account left empty.
const NO_NAME: &str = "(no name)";

pub fn command(command: ShareCommand, json: bool) -> anyhow::Result<()> {
    match command {
        ShareCommand::Id => id(json),
        ShareCommand::Invite { project, code } => invite(&project, &code, json),
        ShareCommand::Invites => invites(json),
        ShareCommand::Accept(args) => accept(args, json),
        ShareCommand::Decline { number } => decline(number, json),
        ShareCommand::Members { project } => members(&project, json),
        ShareCommand::Remove { project, person } => remove(&project, &person, json),
        ShareCommand::Leave { project } => leave(&project, json),
        ShareCommand::Rejoin { project } => rejoin(&project, json),
        ShareCommand::Alias { project, alias } => change_alias(&project, alias.as_deref(), json),
    }
}

/// An enrolled store with its relay connection and device keys.
struct Session {
    paths: StorePaths,
    context: Context,
    transport: HttpTransport,
    secrets: Box<dyn SecretStore>,
}

impl Session {
    /// Fails with a usage error, saying what to run, unless sync is enabled.
    fn open() -> anyhow::Result<Self> {
        let paths = StorePaths::discover().context("discover Tracker paths")?;
        let context = Context::open()?;
        let enrollment = crate::sync::enrolled(&context)?;
        let (origin, secrets) = crate::sync::recorded(&paths, &enrollment)?;
        let transport = crate::sync::transport(&origin)?;
        let _ = RELAY.set(enrollment.relay);
        Ok(Self {
            paths,
            context,
            transport,
            secrets,
        })
    }

    /// The configured display name, which invitations and acceptances carry.
    fn name(&self) -> anyhow::Result<String> {
        crate::config::Config::load(&self.paths)?
            .name
            .ok_or_else(|| {
                AppError::usage(
                    "no name is set; set the name that the people of your shared projects see with tracker config set name <name>",
                )
                .into()
            })
    }

    /// Runs `work` with the sync engine, waiting for a running sync to end.
    fn engine<R>(
        &mut self,
        work: impl FnOnce(&mut SyncEngine<'_, HttpTransport>) -> anyhow::Result<R>,
    ) -> anyhow::Result<R> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match SyncEngine::open(
                &mut self.context.store,
                &self.transport,
                self.secrets.as_ref(),
            ) {
                Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Ok(mut engine) => return work(&mut engine),
                Err(error) => return Err(sync_error(error)),
            }
        }
    }

    /// Syncs once, so that the mailbox and rosters are current. Offline, it
    /// warns and goes on with what this device has.
    fn sync(&mut self) -> anyhow::Result<()> {
        if let Err(error) = self.try_sync()? {
            errln!("warning: the relay cannot be reached ({error}); showing what this device has");
        }
        Ok(())
    }

    /// Syncs once; the inner error says why the relay cannot be reached.
    fn try_sync(&mut self) -> anyhow::Result<Result<(), String>> {
        let name = crate::config::Config::load(&self.paths)?.name;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match tracker_sync::sync_once(
                &mut self.context.store,
                &self.transport,
                self.secrets.as_ref(),
                &mut OsRandom,
                now_ms()?,
                name.as_deref(),
            ) {
                Err(SyncError::Busy) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Ok(_) => return Ok(Ok(())),
                Err(SyncError::Offline(error)) => return Ok(Err(error.to_string())),
                Err(error) => return Err(sync_error(error)),
            }
        }
    }

    /// Syncs, so the mailbox is read, unless invitation `number` is already
    /// here. Only then: a sync could forget an invitation the relay lost and
    /// renumber the ones after it, which the user chose by number.
    fn look_for_invitation(&mut self, number: usize) -> anyhow::Result<()> {
        let here = self.engine(|engine| Ok(waiting(engine)?.len()))?;
        if (1..=here).contains(&number) {
            return Ok(());
        }
        if let Err(error) = self.try_sync()? {
            return Err(AppError::Sync(format!(
                "there is no invitation {number} on this device, and the relay cannot be reached to look for new ones ({error}); when it can, tracker share invites lists them"
            ))
            .into());
        }
        Ok(())
    }

    fn project(&self, value: &str) -> anyhow::Result<ProjectId> {
        self.context.project(Some(value))
    }

    /// The project's name, and its key as shown here.
    fn project_name(&self, project: ProjectId) -> anyhow::Result<(String, Option<String>)> {
        let view = self.context.view()?;
        let aliases = self.context.aliases()?;
        Ok(view.projects.get(&project).map_or_else(
            || (project.to_string(), None),
            |found| {
                (
                    found.name.clone(),
                    tracker_app::ids::shown_key(found, &aliases).map(str::to_owned),
                )
            },
        ))
    }
}

fn id(json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    session.name()?;
    let published = session.engine(|engine| {
        engine
            .publish_key_bundle(&mut OsRandom)
            .map_err(sharing_error)
    })?;
    let mut warnings = vec![UPGRADE.to_owned()];
    if !published.unsupported_seed_algs.is_empty() {
        warnings.push(
            "This account has an encryption key of a kind this version does not know; upgrade tracker.".to_owned(),
        );
    }
    let share_code = published.share_code.to_string();
    if json {
        return print_json(ResultData::ShareId {
            share_code,
            warnings,
        });
    }
    outln!("Your share code (public; send it to the person inviting you):")?;
    outln!()?;
    outln!("  {share_code}")?;
    outln!()?;
    for warning in warnings {
        outln!("{warning}")?;
    }
    Ok(())
}

fn invite(project: &str, code: &str, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    let name = session.name()?;
    let code = parse_code(code)?;
    let project = session.project(project)?;
    // By ID once the keyring confirms it, by name before (as `add` finds it).
    let inbox = match session.context.store.account_inbox()? {
        Some(inbox) => Some(inbox),
        None => tracker_core::default_project(&session.context.view()?),
    };
    if inbox == Some(project) {
        return Err(AppError::conflict(
            "the Inbox cannot be shared; move its tasks to another project with tracker move, and share that",
        )
        .into());
    }
    refuse_if_joined(&session, project, "invite")?;
    let outcome = session.engine(|engine| {
        engine
            .invite(project, &code, Some(&name), &mut OsRandom, now_ms()?)
            .map_err(sharing_error)
    })?;
    let (project_name, key) = session.project_name(project)?;
    let warnings = vec![
        WHOLE_PROJECT.to_owned(),
        WITHDRAWAL.to_owned(),
        UPGRADE.to_owned(),
    ];
    if json {
        return print_json(ResultData::Invited(InvitedJson {
            project: project.to_string(),
            project_name,
            key,
            share_code: code.to_string(),
            person: outcome.person.to_string(),
            added: outcome.added,
            step: step_name(outcome.step).to_owned(),
            warnings,
        }));
    }
    let again = if outcome.added { "" } else { " again" };
    outln!(
        "Invited {}{again} to {}.",
        short_code(&code),
        with_key(&project_name, key.as_deref())
    )?;
    for warning in warnings {
        outln!("{warning}")?;
    }
    if outcome.step != InvitationStep::Posted {
        outln!("The invitation is not sent yet; the next sync sends it.")?;
    }
    Ok(())
}

/// Only the owner of a project can invite or remove; a member is told who
/// that is.
fn refuse_if_joined(session: &Session, project: ProjectId, what: &str) -> anyhow::Result<()> {
    let joined = session
        .context
        .store
        .shared_projects()?
        .iter()
        .any(|shared| {
            shared.project == project
                && matches!(shared.role, tracker_store::SharedRole::Joined { .. })
        });
    if !joined {
        return Ok(());
    }
    let view = session.context.view()?;
    let codes = session.context.share_codes()?;
    let (name, owner) = view
        .projects
        .get(&project)
        .map(|found| {
            let me = session.context.identity().unwrap_or_default();
            (
                found.name.clone(),
                people::person_name(&view, &me, &codes, project, found.owner),
            )
        })
        .unwrap_or_else(|| (project.to_string(), "its owner".to_owned()));
    Err(AppError::conflict(format!(
        "{name} is shared with you by {owner}; only its owner can {what}"
    ))
    .into())
}

fn invites(json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    session.sync()?;
    let (received, sent) = session.engine(|engine| {
        let sent = engine.pending_invitations().map_err(sharing_error)?;
        Ok((waiting(engine)?, sent))
    })?;
    let view = session.context.view()?;
    let received: Vec<ReceivedInvitationJson> = received
        .iter()
        .enumerate()
        .map(|(index, invitation)| ReceivedInvitationJson {
            number: index + 1,
            sender_code: invitation.sender_code.to_string(),
            verified: invitation.known_sender,
            project: invitation
                .content
                .as_ref()
                .map(|content| content.project.to_string()),
            project_name: invitation
                .content
                .as_ref()
                .map(|content| content.project_name.clone()),
            owner_name: invitation
                .content
                .as_ref()
                .map(|content| content.owner_name.clone()),
            seen_at: invitation.seen_at,
        })
        .collect();
    let sent: Vec<SentInvitationJson> = sent
        .iter()
        .map(|invitation| {
            let project = view.projects.get(&invitation.project);
            SentInvitationJson {
                project: invitation.project.to_string(),
                project_name: project.map(|found| found.name.clone()),
                key: project.and_then(|found| found.key.clone()),
                share_code: invitation.recipient_code.to_string(),
                code_start: short_code(&invitation.recipient_code),
                person: invitation.person.to_string(),
                step: step_name(invitation.step).to_owned(),
            }
        })
        .collect();
    if json {
        return print_json(ResultData::Invitations(InvitationsJson { received, sent }));
    }
    if received.is_empty() && sent.is_empty() {
        outln!("no invitations")?;
        return Ok(());
    }
    for invitation in &received {
        match (&invitation.project_name, &invitation.owner_name) {
            (Some(project), Some(owner)) => outln!(
                "{}  {}, from {} (names not verified)",
                invitation.number,
                or_placeholder(project),
                or_placeholder(owner)
            )?,
            _ => outln!(
                "{}  an invitation this account cannot read; decline it",
                invitation.number
            )?,
        }
        let known = if invitation.verified {
            " (owns a project you joined)"
        } else {
            ""
        };
        outln!("   sender: {}{known}", invitation.sender_code)?;
    }
    if !received.is_empty() {
        outln!(
            "Check the sender's code with them, then: tracker share accept <number> --from <their code>"
        )?;
    }
    if !sent.is_empty() {
        if !received.is_empty() {
            outln!()?;
        }
        outln!("Sent, not accepted yet:")?;
        for invitation in &sent {
            let state = if invitation.step == "posted" {
                "sent"
            } else {
                "waiting for the next sync to send it"
            };
            outln!(
                "  {} to {}: {state}",
                with_key(
                    invitation
                        .project_name
                        .as_deref()
                        .unwrap_or(&invitation.project),
                    invitation.key.as_deref()
                ),
                invitation.code_start
            )?;
        }
    }
    Ok(())
}

/// The invitations that wait for an answer, numbered from 1 in this order.
fn waiting(engine: &SyncEngine<'_, HttpTransport>) -> anyhow::Result<Vec<ReceivedInvitation>> {
    Ok(engine
        .incoming_invitations()
        .map_err(sharing_error)?
        .into_iter()
        .filter(|invitation| invitation.state == IncomingState::Seen)
        .collect())
}

/// The invitation `number` names among those waiting.
fn numbered(
    engine: &SyncEngine<'_, HttpTransport>,
    number: usize,
) -> anyhow::Result<ReceivedInvitation> {
    waiting(engine)?
        .into_iter()
        .nth(number.wrapping_sub(1))
        .ok_or_else(|| {
            AppError::not_found(format!(
                "there is no invitation {number}; tracker share invites lists them"
            ))
            .into()
        })
}

fn accept(args: ShareAcceptArgs, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    let name = session.name()?;
    let from = args.from.as_deref().map(parse_code).transpose()?;
    let number = args.number;
    session.look_for_invitation(number)?;
    let accepted = session.engine(|engine| {
        let invitation = numbered(engine, number)?;
        let check = match (&from, args.unverified) {
            (Some(code), _) => SenderCheck::ShareCode(code),
            (None, true) => SenderCheck::Unverified,
            (None, false) => SenderCheck::KnownOwner,
        };
        engine
            .accept(&invitation.id, check, Some(&name), &mut OsRandom, now_ms()?)
            .map_err(|error| accept_error(error, number))
    })?;
    for (stream, error) in &accepted.pull.faults {
        errln!("warning: the project's first sync failed for stream {stream}: {error}");
    }
    // Aliases and former keys count as taken too, which the store knows.
    session.context.store.alias_joined_projects()?;
    let (key, owner_key) = match session.context.aliases()?.remove(&accepted.project) {
        Some(alias) => (Some(alias), accepted.project_key),
        None => (accepted.project_key, None),
    };
    if json {
        return print_json(ResultData::Joined(JoinedJson {
            project: accepted.project.to_string(),
            project_name: accepted.project_name,
            owner_name: accepted.owner_name,
            owner_code: accepted.owner_code.to_string(),
            key,
            owner_key,
            tasks: accepted.tasks,
            already_joined: accepted.already_joined,
            name_said: accepted.name_said,
        }));
    }
    let project = or_placeholder(&accepted.project_name);
    match &key {
        Some(key) => outln!(
            "Joined {project} as {key}. {}.",
            count(accepted.tasks, "task", "tasks")
        )?,
        None => outln!("Joined {project}. Its tasks arrive with the next sync.")?,
    }
    if let (Some(key), Some(owner_key)) = (&key, &owner_key) {
        outln!(
            "{owner_key} is taken here, so its tasks are named {key}-1, {key}-2 and so on in this store; change that with tracker share alias {key} <key>."
        )?;
    }
    outln!(
        "Shared by {} ({}).",
        or_placeholder(&accepted.owner_name),
        accepted.owner_code
    )?;
    if accepted.already_joined {
        outln!("You had joined it already, as on another device.")?;
    }
    if !accepted.name_said {
        outln!("Your name shows in the project once a later sync can say it.")?;
    }
    Ok(())
}

/// Shows or changes the local alias of a project shared with this account
/// (design §6.9). An alias never leaves this store.
fn change_alias(project: &str, alias: Option<&str>, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let project = context.project(Some(project))?;
    let view = context.view()?;
    let found = view
        .projects
        .get(&project)
        .context("the resolved project should exist")?;
    let joined = context.store.shared_projects()?.iter().any(|shared| {
        shared.project == project && matches!(shared.role, tracker_store::SharedRole::Joined { .. })
    });
    let typed = tracker_app::ids::shown_key(found, &context.aliases()?)
        .map_or_else(|| shell_word(&found.name), str::to_owned);
    if !joined {
        return Err(AppError::conflict(format!(
            "{} is not shared with you, so it has no alias; change its key with tracker project key {typed} <key>",
            found.name
        ))
        .into());
    }
    let mut aliases = context.aliases()?;
    if let Some(alias) = alias {
        let alias = tracker_core::normalize_new_key(alias)?;
        if !tracker_core::alias_is_free(&view, project, &aliases, &alias) {
            return Err(AppError::conflict(format!(
                "{alias} is taken here by another project, now or before; choose another key"
            ))
            .into());
        }
        context.store.set_project_alias(project, &alias)?;
        aliases.insert(project, alias);
    }
    let alias = aliases.get(&project).cloned();
    if json {
        return print_json(ResultData::Alias {
            project: project.to_string(),
            project_name: found.name.clone(),
            owner_key: found.key.clone(),
            alias,
        });
    }
    match alias.or_else(|| found.key.clone()) {
        Some(key) => outln!("{key}")?,
        None => outln!("{} has no key yet", found.name)?,
    }
    Ok(())
}

fn decline(number: usize, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    session.look_for_invitation(number)?;
    let invitation = session.engine(|engine| {
        let invitation = numbered(engine, number)?;
        engine.decline(&invitation.id).map_err(sharing_error)?;
        Ok(invitation)
    })?;
    let project = invitation.content.as_ref().map_or_else(
        || "a project".to_owned(),
        |content| or_placeholder(&content.project_name),
    );
    let message = format!(
        "declined invitation {number} to {project} from {}; its sender still sees it as not accepted",
        invitation.sender_code
    );
    if json {
        return print_json(ResultData::Message {
            message,
            repair: None,
        });
    }
    outln!("{message}")?;
    Ok(())
}

/// Reads only the store, as this device last synced: no relay, no secrets,
/// and no wait for a running sync. `sync now` or the daemon refreshes it.
fn members(project: &str, json: bool) -> anyhow::Result<()> {
    let context = Context::open()?;
    let account =
        tracker_core::SyncAccountId::from_bytes(crate::sync::enrolled(&context)?.account_id);
    let project = context.project(Some(project))?;
    let view = context.view()?;
    let aliases = context.aliases()?;
    let (project_name, key) = view.projects.get(&project).map_or_else(
        || (project.to_string(), None),
        |found| {
            (
                found.name.clone(),
                tracker_app::ids::shown_key(found, &aliases).map(str::to_owned),
            )
        },
    );
    let people: Vec<MemberJson> = context
        .store
        .shared_people()?
        .into_iter()
        .filter(|person| person.project == project)
        .map(|person| {
            let said = view.people.get(&(project, person.person));
            let removed = said.is_some_and(|said| said.removed)
                || roster_removed(&context, project, person.account)?;
            Ok(MemberJson {
                person: person.person.to_string(),
                name: said.and_then(|said| said.name.clone()),
                share_code: tracker_sync::share_code(person.account).to_string(),
                me: person.account == account,
                owner: person.is_owner,
                state: if person.is_owner {
                    "owner"
                } else if removed {
                    "removed"
                } else if said.is_some_and(|said| said.left) {
                    "left"
                } else if said.is_some_and(|said| said.accepted.is_some()) {
                    "accepted"
                } else {
                    "invited"
                }
                .to_owned(),
            })
        })
        .collect::<anyhow::Result<_>>()?;
    if json {
        return print_json(ResultData::Members(MembersJson {
            project: project.to_string(),
            project_name,
            me: context.me()?.map(|me| me.to_string()),
            people,
        }));
    }
    if people.is_empty() {
        let named = key.as_deref().unwrap_or(&project_name);
        outln!(
            "{project_name} is not shared; tracker share invite {named} <share code> shares it"
        )?;
        return Ok(());
    }
    let label = |person: &MemberJson| {
        let mut marks = Vec::new();
        if person.me {
            marks.push("me");
        }
        if person.owner {
            marks.push("owner");
        }
        let name = person.name.as_deref().map_or("(no name yet)", |name| {
            if name.is_empty() { NO_NAME } else { name }
        });
        if marks.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({})", marks.join(", "))
        }
    };
    let width = people
        .iter()
        .map(|person| label(person).chars().count())
        .max()
        .unwrap_or(0);
    for person in &people {
        let state = match person.state.as_str() {
            "invited" => "invited, not accepted",
            state => state,
        };
        outln!(
            "{:width$}  {}  {state}",
            label(person),
            short_text_code(&person.share_code)
        )?;
    }
    Ok(())
}

/// Whether the project's verified roster removed the account and has not
/// added it again. It says so before the owner's `member.remove` arrives,
/// and on the removed person's own device, where it never does.
fn roster_removed(
    context: &Context,
    project: ProjectId,
    account: tracker_core::SyncAccountId,
) -> anyhow::Result<bool> {
    let Some(shared) = context
        .store
        .shared_projects()?
        .into_iter()
        .find(|shared| shared.project == project)
    else {
        return Ok(false);
    };
    Ok(context
        .store
        .membership(shared.owner, &shared.stream, account)?
        .last()
        .is_some_and(|range| range.last.is_some()))
}

/// Removes a person from one of my shared projects, or withdraws their
/// invitation (sharing phase 2 design §7). It never prompts.
fn remove(project: &str, person: &str, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    let project = session.project(project)?;
    refuse_if_joined(&session, project, "remove people")?;
    let (project_name, key) = session.project_name(project)?;
    let named = shell_word(key.as_deref().unwrap_or(&project_name));
    let view = session.context.view()?;
    let me = session.context.identity()?;
    let codes = session.context.share_codes()?;
    let id = people::find_person(&view, &me, &codes, Some(project), person)?;
    if me.is_me(id) {
        return Err(remove_error(
            SharingError::RemoveOwner,
            "",
            &project_name,
            &named,
        ));
    }
    let who = people::person_name(&view, &me, &codes, project, id);
    let listed = session
        .context
        .store
        .shared_people()?
        .into_iter()
        .find(|listed| listed.project == project && listed.person == id)
        .ok_or_else(|| remove_error(SharingError::NotAMember, &who, &project_name, &named))?;
    let said = view.people.get(&(project, id));
    if said.is_some_and(|said| said.removed)
        || roster_removed(&session.context, project, listed.account)?
    {
        // Done already, as the people list shows. A removal begun on another
        // device and not finished is finished by a sync, as asking again
        // means.
        let unfinished = said.is_none_or(|said| !said.removed)
            || session
                .context
                .store
                .removals_without_cut()?
                .contains(&project);
        if unfinished {
            session.sync()?;
        }
        return already_removed(&who, &project_name, json);
    }
    let invitation = said.is_none_or(|said| said.accepted.is_none());
    let name = said.and_then(|said| said.name.clone());
    let outcome = session.engine(|engine| {
        match engine.remove_member(project, listed.account, &mut OsRandom, now_ms()?) {
            Ok(outcome) => Ok(Some(outcome)),
            // Its sync finished a removal of them that another device began.
            Err(SharingError::AlreadyRemoved) => Ok(None),
            Err(error) => Err(remove_error(error, &who, &project_name, &named)),
        }
    })?;
    let Some(outcome) = outcome else {
        return already_removed(&who, &project_name, json);
    };
    let mut warnings = Vec::new();
    if let Some(step) = outcome.waiting {
        warnings.push(format!(
            "Removing {who} from {} is not finished: the relay could not be reached.",
            with_key(&project_name, key.as_deref())
        ));
        if step < tracker_sync::RemovalStep::RemovalAppended {
            warnings.push(format!("Until it is, {who} can still read the project."));
        }
        warnings.push(
            "The next sync finishes it: run tracker sync now once the relay can be reached; until then tracker doctor lists it."
                .to_owned(),
        );
    }
    warnings.push(REMOVE_UPGRADE.to_owned());
    if json {
        return print_json(ResultData::Removed(RemovedJson {
            project: project.to_string(),
            project_name,
            key,
            person: id.to_string(),
            name,
            share_code: tracker_sync::share_code(listed.account).to_string(),
            invitation,
            complete: outcome.waiting.is_none(),
            unassigned: outcome.unassigned,
            key_updates: outcome.key_updates,
            warnings,
        }));
    }
    let shown = with_key(&project_name, key.as_deref());
    if outcome.waiting.is_none() {
        if invitation {
            outln!("Withdrew the invitation of {who} to {shown}.")?;
        } else {
            outln!("Removed {who} from {shown}.")?;
        }
        outln!(
            "{who} keeps what they already received, and can read nothing written from now on."
        )?;
        match outcome.unassigned {
            0 => outln!("No open tasks were assigned to {who}.")?,
            1 => outln!("1 open task that was assigned to {who} is now unassigned.")?,
            n => outln!("{n} open tasks that were assigned to {who} are now unassigned.")?,
        }
        outln!(
            "Sent the project's new key to {}.",
            count(outcome.key_updates, "person", "people")
        )?;
    }
    for warning in warnings {
        outln!("{warning}")?;
    }
    Ok(())
}

fn already_removed(who: &str, project_name: &str, json: bool) -> anyhow::Result<()> {
    let message = format!("{who} was already removed from {project_name}");
    if json {
        return print_json(ResultData::Message {
            message,
            repair: None,
        });
    }
    outln!("{message}.")?;
    Ok(())
}

/// A refused removal, naming the person and the project. Nothing was
/// removed.
fn remove_error(error: SharingError, who: &str, project: &str, named: &str) -> anyhow::Error {
    match error {
        SharingError::RemoveOwner => AppError::conflict(format!(
            "you cannot remove yourself from {project}, which you own"
        ))
        .into(),
        SharingError::NotAMember => AppError::conflict(format!(
            "{who} is not among the people of {project} now; tracker share members {named} lists them"
        ))
        .into(),
        SharingError::RemovalInProgress => AppError::conflict(format!(
            "removing someone from {project} is not finished yet; run tracker sync now to finish it, then try again"
        ))
        .into(),
        SharingError::RemovalSuperseded => AppError::conflict(format!(
            "another of your devices changed the people of {project} first, so nobody was removed; check tracker share members {named}, then try again"
        ))
        .into(),
        SharingError::RemovalBegun { account, name } => AppError::conflict(format!(
            "the removal of {} from {project} was begun and is not finished, so nobody else can be removed yet; run tracker sync now to finish it, then try again",
            name.unwrap_or_else(|| short_code(&tracker_sync::share_code(account)))
        ))
        .into(),
        SharingError::ManifestTooLarge { count, limit } => AppError::conflict(format!(
            "{project} has {count} changes since it was shared or since someone was last removed, more than the {limit} the relay accepts for a removal; ask whoever runs the relay to raise TRACKER_SERVER_MAX_CUT_DIGESTS"
        ))
        .into(),
        error => sharing_error(error),
    }
}

fn leave(project: &str, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    let project = session.project(project)?;
    let (project_name, key) = session.project_name(project)?;
    let left = session.engine(|engine| {
        engine
            .leave(project, &mut OsRandom, now_ms()?)
            .map_err(|error| membership_error(error, &project_name))
    })?;
    if json {
        return print_json(ResultData::Left {
            project: project.to_string(),
            project_name,
            unsent: left.unsent,
        });
    }
    let named = shell_word(key.as_deref().unwrap_or(&project_name));
    outln!("Left {project_name}: it no longer syncs on any of your devices.")?;
    outln!("Its tasks stay here, hidden from next and list; see them with --project {named}.")?;
    if left.unsent > 0 {
        outln!(
            "{} made here wait until you rejoin.",
            count(left.unsent, "change", "changes")
        )?;
    }
    outln!("tracker share rejoin {named} syncs it again.")?;
    Ok(())
}

fn rejoin(project: &str, json: bool) -> anyhow::Result<()> {
    let mut session = Session::open()?;
    let project = session.project(project)?;
    let (project_name, _) = session.project_name(project)?;
    let pulled = session.engine(|engine| {
        engine
            .rejoin(project, &mut OsRandom, now_ms()?)
            .map_err(|error| membership_error(error, &project_name))
    })?;
    for (stream, error) in &pulled.faults {
        errln!("warning: the project's sync failed for stream {stream}: {error}");
    }
    if json {
        return print_json(ResultData::Rejoined {
            project: project.to_string(),
            project_name,
            pulled: pulled.applied + pulled.released,
        });
    }
    outln!("Rejoined {project_name}; it syncs again on all of your devices.")?;
    Ok(())
}

fn parse_code(code: &str) -> anyhow::Result<ShareCode> {
    code.parse()
        .map_err(|error| AppError::usage(format!("{code:?} is not a share code: {error}")).into())
}

const fn step_name(step: InvitationStep) -> &'static str {
    match step {
        InvitationStep::Intended => "intended",
        InvitationStep::EntryAppended => "entry_appended",
        InvitationStep::InviteEmitted => "invite_emitted",
        InvitationStep::Sealed => "sealed",
        InvitationStep::Posted => "posted",
    }
}

/// `tracker-share-1-abcde-fghij…`: enough of a code to tell people apart.
fn short_code(code: &ShareCode) -> String {
    short_text_code(&code.to_string())
}

fn short_text_code(code: &str) -> String {
    const SHOWN: usize = "tracker-share-1-abcde-fghij".len();
    match code.get(..SHOWN) {
        Some(start) => format!("{start}…"),
        None => code.to_owned(),
    }
}

fn with_key(name: &str, key: Option<&str>) -> String {
    match key {
        Some(key) => format!("{name} ({key})"),
        None => name.to_owned(),
    }
}

/// A name another account chose, which may be empty.
fn or_placeholder(name: &str) -> String {
    if name.is_empty() {
        NO_NAME.to_owned()
    } else {
        name.to_owned()
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// A project name or key as it can be typed in a shell.
fn shell_word(text: &str) -> String {
    if text
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
    {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The recorded relay, set by [`Session::open`], so that a refusal because
/// the device list keeps this device from syncing says how to sync again
/// wherever in a command it comes from.
static RELAY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn sync_error(error: SyncError) -> anyhow::Error {
    match (error, RELAY.get()) {
        (
            error @ (SyncError::DeviceRemoved { .. }
            | SyncError::DeviceRetired { .. }
            | SyncError::DeviceNotListed),
            Some(relay),
        ) => crate::devices::failure(error, relay),
        (error, _) => AppError::Sync(format!("sharing failed: {error}")).into(),
    }
}

/// `leave` and `rejoin` name the project when it is not one they apply to.
fn membership_error(error: SharingError, project: &str) -> anyhow::Error {
    match error {
        SharingError::ProjectNotFound => {
            AppError::not_found(format!("{project} is not shared with you")).into()
        }
        SharingError::OwnProject => AppError::conflict(format!(
            "you own {project}; only a person it is shared with can leave or rejoin it"
        ))
        .into(),
        error => sharing_error(error),
    }
}

/// A message a person can act on, with the exit code of its kind.
fn sharing_error(error: SharingError) -> anyhow::Error {
    match error {
        SharingError::RelayWithoutSharing => AppError::Sync(
            "the relay does not support sharing; whoever runs it must upgrade it before projects can be shared".to_owned(),
        )
        .into(),
        SharingError::NoIdentity => AppError::Sync(
            "this account has no person ID yet; run tracker sync now, then try again".to_owned(),
        )
        .into(),
        SharingError::OwnShareCode => {
            AppError::usage("that share code is your own; use the code of the person to invite")
                .into()
        }
        SharingError::NoKeyBundle => AppError::not_found(
            "no account with that share code has shared on this relay; ask the person to run tracker share id with this relay first, then invite them again",
        )
        .into(),
        SharingError::InvalidBundle(_)
        | SharingError::BundleNotExtended
        | SharingError::DeviceConflict
        | SharingError::InvalidEncryptionKey(_) => AppError::Sync(format!(
            "the relay is at fault: {error}; nothing was shared"
        ))
        .into(),
        SharingError::KeyConflict => AppError::Sync(
            "two devices of this account disagree about its encryption key, so sharing stops until that is resolved; please report it".to_owned(),
        )
        .into(),
        SharingError::NoDisplayName => AppError::usage(
            "no name is set; set the name that the people of your shared projects see with tracker config set name <name>",
        )
        .into(),
        SharingError::InvalidDisplayName(reason) => AppError::usage(format!(
            "the configured name is not valid: {reason}; change it with tracker config set name <name>"
        ))
        .into(),
        SharingError::ProjectNotFound => AppError::not_found("no such project").into(),
        SharingError::OwnProject => {
            AppError::conflict("you own that project; only a person it is shared with can leave or rejoin it").into()
        }
        SharingError::InvitationNotFound => AppError::not_found(
            "that invitation is no longer waiting; tracker share invites lists those that are",
        )
        .into(),
        SharingError::InvitationAccepted => {
            AppError::conflict("that invitation was accepted already").into()
        }
        SharingError::NotOwnProject => AppError::conflict(
            "the project is shared with you by its owner; only its owner can invite",
        )
        .into(),
        SharingError::RelayWithoutRemoval => AppError::Sync(
            "the relay does not support removing people; whoever runs it must upgrade it first"
                .to_owned(),
        )
        .into(),
        SharingError::RemoveNotOwner => AppError::conflict(
            "the project is shared with you by its owner; only its owner can remove people",
        )
        .into(),
        SharingError::RemoveOwner
        | SharingError::NotAMember
        | SharingError::AlreadyRemoved
        | SharingError::RemovalSuperseded
        | SharingError::ManifestTooLarge { .. } => AppError::conflict(error.to_string()).into(),
        SharingError::DeviceCutTooLarge { count, limit } => AppError::conflict(format!(
            "a device removed from a person's account signed {count} changes in this project, more than the {limit} the relay accepts, so the project still accepts changes signed by that device; ask whoever runs the relay to raise TRACKER_SERVER_MAX_CUT_DIGESTS"
        ))
        .into(),
        SharingError::DeviceCutRaced => AppError::conflict(
            "the project's changes kept arriving while a removed device's changes were being made to stop counting, so the project still accepts changes signed by that device; run tracker sync now to try again",
        )
        .into(),
        SharingError::RemovalInProgress => AppError::conflict(
            "removing someone from this project is not finished yet; run tracker sync now to finish it, then try again",
        )
        .into(),
        SharingError::RemovalBegun { account, name } => AppError::conflict(format!(
            "the removal of {} from this project was begun and is not finished; run tracker sync now to finish it, then try again",
            name.unwrap_or_else(|| short_code(&tracker_sync::share_code(account)))
        ))
        .into(),
        SharingError::PersonIsActor => AppError::conflict(
            "that person's ID already made changes in this project, so they cannot be invited to it; share another project with them",
        )
        .into(),
        SharingError::PersonOnRoster => AppError::conflict(
            "the project's people already include that person under another account",
        )
        .into(),
        SharingError::Roster(fault) => {
            AppError::Sync(format!("the relay is at fault with the project's people: {fault}")).into()
        }
        SharingError::Invitation(reason) => {
            anyhow::anyhow!("the invitation cannot be sealed: {reason}")
        }
        SharingError::Op(error) => anyhow::Error::new(error),
        SharingError::Sync(error) => sync_error(error),
    }
}

/// A refused acceptance. Nothing was written, and the invitation still waits.
fn accept_error(error: AcceptError, number: usize) -> anyhow::Error {
    let decline = format!("decline it with tracker share decline {number}");
    match error {
        AcceptError::NoDisplayName => sharing_error(SharingError::NoDisplayName),
        AcceptError::InvalidDisplayName(reason) => {
            sharing_error(SharingError::InvalidDisplayName(reason))
        }
        AcceptError::NotFound => sharing_error(SharingError::InvitationNotFound),
        AcceptError::Declined => AppError::conflict(format!("invitation {number} was declined")).into(),
        AcceptError::SenderNotVerified { sender } => AppError::usage(format!(
            "invitation {number} comes from {sender}, and nothing shows that this is the person you think. \
             Ask them for their share code by another channel you trust, such as a call; \
             if it is the same, run tracker share accept {number} --from <their code>. \
             To accept without checking, add --unverified"
        ))
        .into(),
        AcceptError::SenderMismatch { sender } => AppError::conflict(format!(
            "invitation {number} comes from {sender}, not from the share code given; check the code with the person who invited you, or {decline}"
        ))
        .into(),
        AcceptError::Roster(fault) => AppError::Sync(format!(
            "the relay is at fault with the project's people: {fault}"
        ))
        .into(),
        error @ (AcceptError::Malformed(_)
        | AcceptError::UnsupportedAlgorithm(_)
        | AcceptError::WrongRecipient
        | AcceptError::OwnSender
        | AcceptError::NotOnRoster
        | AcceptError::RosterAccountKey
        | AcceptError::RosterPerson
        | AcceptError::SenderDeviceNotCertified
        | AcceptError::BadSignature
        | AcceptError::Unreadable(_)
        | AcceptError::KeyringStream
        | AcceptError::StreamHeld
        | AcceptError::AlreadyShared) => AppError::conflict(format!(
            "invitation {number} cannot be accepted: {error}; {decline}"
        ))
        .into(),
        AcceptError::ProjectHeld => AppError::conflict(format!(
            "invitation {number} cannot be accepted: {}",
            AcceptError::ProjectHeld
        ))
        .into(),
        AcceptError::Sharing(error) => sharing_error(error),
        AcceptError::Sync(error) => sync_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{SharingError, sharing_error, shell_word, short_text_code};

    /// A device cut that the relay kept asking to build again is not worded
    /// as another sync running.
    #[test]
    fn a_device_cut_that_kept_racing_says_what_happened() {
        let message = sharing_error(SharingError::DeviceCutRaced).to_string();
        assert!(
            message.starts_with("the project's changes kept arriving"),
            "{message}"
        );
        assert!(
            message.contains("still accepts changes signed by that device"),
            "{message}"
        );
        assert!(
            message.ends_with("run tracker sync now to try again"),
            "{message}"
        );
    }

    #[test]
    fn codes_are_shortened_and_words_quoted() {
        assert_eq!(
            short_text_code("tracker-share-1-abcde-fghij-klmno"),
            "tracker-share-1-abcde-fghij…"
        );
        assert_eq!(shell_word("YT"), "YT");
        assert_eq!(shell_word("YouTube channel"), "'YouTube channel'");
        assert_eq!(shell_word("Dana's"), r"'Dana'\''s'");
    }
}
