//! People as commands name them (sharing design §6.7): who "me" is, finding a
//! person among a project's people by `me`, display name or share code
//! prefix, and naming one in output.

use std::collections::{BTreeMap, BTreeSet};

use tracker_core::{AccountId, Assignees, ProjectId, SyncAccountId, Task, View};

use crate::{context::Context, error::AppError};

const SHARE_CODE_PREFIX: &str = "tracker-share-1-";
/// Shorter prefixes would match too many codes, and could be a word meant as
/// a name.
const SHARE_CODE_MIN_LETTERS: usize = 4;
const SHARE_CODE_LETTERS: usize = 51;

/// The person this store writes as, with every ID it has written as before:
/// adopting an account at enrollment changes the ID but rewrites no task, so
/// a task assigned to the former local ID is still mine (ADR 0005).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Me {
    /// `None` until the store's first write.
    pub current: Option<AccountId>,
    pub ids: BTreeSet<AccountId>,
}

impl Me {
    pub fn new(current: AccountId) -> Self {
        Self {
            current: Some(current),
            ids: BTreeSet::from([current]),
        }
    }

    pub fn is_me(&self, id: AccountId) -> bool {
        self.ids.contains(&id)
    }
}

impl Context {
    /// Who "me" is in this store, with the IDs it adopted from.
    pub fn identity(&self) -> anyhow::Result<Me> {
        let current = self.me()?;
        let mut ids = self.store.accounts()?;
        ids.extend(current);
        Ok(Me { current, ids })
    }

    /// The share codes of the people on the rosters this store keeps.
    pub fn share_codes(&self) -> anyhow::Result<ShareCodes> {
        Ok(ShareCodes::from_roster(&self.store.shared_people()?))
    }

    /// The projects that have other people now, from the verified rosters
    /// this store keeps, as this device last synced.
    pub fn with_others(&self, view: &View, me: &Me) -> anyhow::Result<WithOthers> {
        let projects = self.store.shared_projects()?;
        let mut current = Vec::new();
        for person in self.store.shared_people()? {
            let Some(shared) = projects
                .iter()
                .find(|shared| shared.project == person.project)
            else {
                continue;
            };
            // The roster keeps a removed account listed; its membership says
            // whether it is a member now.
            let member = self
                .store
                .membership(shared.owner, &shared.stream, person.account)?
                .last()
                .is_some_and(|range| range.last.is_none());
            if member {
                current.push((person.project, person.person));
            }
        }
        Ok(WithOthers::new(view, me, current))
    }
}

/// The projects whose roster lists a current member other than me who has
/// not left: where output names who created a task and who it is assigned
/// to. A project that had other people and has none now is not one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WithOthers(BTreeSet<ProjectId>);

impl WithOthers {
    /// From the current members of each roster, by project and person ID.
    pub fn new(
        view: &View,
        me: &Me,
        members: impl IntoIterator<Item = (ProjectId, AccountId)>,
    ) -> Self {
        Self(
            members
                .into_iter()
                .filter(|(project, person)| {
                    !me.is_me(*person)
                        && view
                            .people
                            .get(&(*project, *person))
                            .is_none_or(|known| !known.left && !known.removed)
                })
                .map(|(project, _)| project)
                .collect(),
        )
    }

    pub fn has_others(&self, project: ProjectId) -> bool {
        self.0.contains(&project)
    }

    /// Whether output names the task's creator: only where it says
    /// something, in a project with other people.
    pub fn shows_creator(&self, task: &Task) -> bool {
        self.has_others(task.project)
    }

    /// Whether output names the task's assignee: in a project with other
    /// people, and elsewhere when it is someone else, such as a person who
    /// has since left.
    pub fn shows_assignee(&self, me: &Me, task: &Task) -> bool {
        self.has_others(task.project) || task.assignee.is_some_and(|id| !me.is_me(id))
    }
}

/// The share code letters of each person on the verified rosters this store
/// keeps, by project. Ops name a person's code only where they were invited,
/// so only the roster has the owner's (TRK-251).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShareCodes(BTreeMap<(ProjectId, AccountId), String>);

impl ShareCodes {
    pub fn from_roster(people: &[tracker_store::SharedPerson]) -> Self {
        people
            .iter()
            .map(|person| (person.project, person.person, person.account))
            .collect()
    }

    /// The person's code letters on `project`'s roster, else on any roster.
    fn of(&self, project: ProjectId, id: AccountId) -> Option<String> {
        self.0.get(&(project, id)).cloned().or_else(|| {
            self.0
                .iter()
                .find_map(|((_, person), letters)| (*person == id).then(|| letters.clone()))
        })
    }
}

impl FromIterator<(ProjectId, AccountId, SyncAccountId)> for ShareCodes {
    fn from_iter<I: IntoIterator<Item = (ProjectId, AccountId, SyncAccountId)>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|(project, person, account)| ((project, person), account.share_code_letters()))
                .collect(),
        )
    }
}

/// Says `name` as my display name, with `member.set`, in each shared project
/// I have not left whose ops show another name of mine: a device does so when
/// the configured name changes (sharing design §6.7). With `unsaid`, also in
/// projects shared with me that show no name of mine yet, as after an
/// acceptance interrupted before it. Returns the projects changed.
pub fn say_name(context: &mut Context, name: &str, unsaid: bool) -> anyhow::Result<Vec<ProjectId>> {
    let shared = context.store.shared_projects()?;
    if shared.is_empty() {
        return Ok(Vec::new());
    }
    context.write_without_naming(|writer| {
        let me = writer.owner();
        let mut said = Vec::new();
        for project in &shared {
            let joined = match project.role {
                tracker_store::SharedRole::Own => false,
                tracker_store::SharedRole::Joined { left: false } => true,
                tracker_store::SharedRole::Joined { left: true } => continue,
            };
            if !writer.view().projects.contains_key(&project.project) {
                continue;
            }
            let current = writer
                .view()
                .people
                .get(&(project.project, me))
                .and_then(|person| person.name.as_deref());
            let wanted = match current {
                Some(current) => current != name,
                None => unsaid && joined,
            };
            if wanted {
                let meta = writer.next_meta()?;
                let op = tracker_core::set_member_name(
                    writer.view(),
                    project.project,
                    name.to_owned(),
                    meta,
                )?;
                writer.append(&op)?;
                said.push(project.project);
            }
        }
        Ok(said)
    })
}

/// Finds the person `value` names among the people of `project`, or of every
/// project when `None`: `me`, then a display name ignoring case, then a
/// prefix of a share code, from its invitation or from `codes`. A project
/// that is not shared has one person, me. A name that fits several people is
/// a conflict, and lists them.
pub fn find_person(
    view: &View,
    me: &Me,
    codes: &ShareCodes,
    project: Option<ProjectId>,
    value: &str,
) -> anyhow::Result<AccountId> {
    let value = tracker_core::normalize_text(value);
    let value = value.as_str();
    if value.eq_ignore_ascii_case("me") {
        return me
            .current
            .ok_or_else(|| AppError::not_found("this store has no person yet").into());
    }
    let people = people_of(view, codes, project);
    let wanted = tracker_core::fold_name(value);
    let by_name: BTreeSet<_> = people
        .iter()
        .filter(|(_, person)| {
            person
                .names
                .iter()
                .any(|name| tracker_core::fold_name(name) == wanted)
        })
        .map(|(id, _)| *id)
        .collect();
    let matches = if by_name.is_empty() {
        share_code_letters(value).map_or_else(BTreeSet::new, |letters| {
            people
                .iter()
                .filter(|(_, person)| person.codes.iter().any(|code| code.starts_with(&letters)))
                .map(|(id, _)| *id)
                .collect()
        })
    } else {
        by_name
    };
    let mut found = matches.iter();
    match (found.next(), found.next()) {
        (Some(id), None) => Ok(*id),
        (Some(_), Some(_)) => {
            let candidates: Vec<_> = matches
                .iter()
                .map(|id| candidate(view, me, &people[id], *id))
                .collect();
            Err(AppError::conflict(format!(
                "person {value:?} is ambiguous: {}; name them by a share code prefix",
                candidates.join(", ")
            ))
            .into())
        }
        (None, _) => Err(AppError::not_found(not_found(view, me, project, value, &people)).into()),
    }
}

/// Whose tasks a list shows: with `everyone`, all; with `--for`, that
/// person's only; otherwise mine and unassigned ones.
pub fn assignees(
    view: &View,
    me: &Me,
    codes: &ShareCodes,
    project: Option<ProjectId>,
    person: Option<&str>,
    everyone: bool,
) -> anyhow::Result<Assignees> {
    if everyone {
        return Ok(Assignees::Everyone);
    }
    let Some(person) = person else {
        return Ok(Assignees::Me(me.ids.clone()));
    };
    let id = find_person(view, me, codes, project, person)?;
    Ok(Assignees::Person(if me.is_me(id) {
        me.ids.clone()
    } else {
        BTreeSet::from([id])
    }))
}

/// A person as lists show them: `me`, their display name in `project`, the
/// start of their share code if they have no name yet, from their invitation
/// or from `codes`, or an unknown person for an ID no project knows, such as
/// a stale assignee.
pub fn person_name(
    view: &View,
    me: &Me,
    codes: &ShareCodes,
    project: ProjectId,
    id: AccountId,
) -> String {
    if me.is_me(id) {
        return "me".to_owned();
    }
    display_name(view, project, id)
        .or_else(|| {
            view.people
                .values()
                .filter(|person| person.id == id)
                .find_map(|person| person.invited)
                .map(|invitation| invitation.account.share_code_letters())
                .or_else(|| codes.of(project, id))
                .map(|letters| short_code(&letters))
        })
        .unwrap_or_else(|| unknown(id))
}

/// A person a task in a project can be assigned to, for front ends that
/// offer a choice instead of taking typed text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignable {
    pub id: AccountId,
    /// As `view` shows the person: `me`, `Ray (me)`, a name or a share code.
    pub label: String,
    /// Text that `find_person` resolves to exactly this person, to pass to
    /// `assign_tasks` or `NewTask::assignee`.
    pub value: String,
}

/// The people of `project` a task can be assigned to: me first, then the
/// others by label. People who left or were removed are not offered, nor anyone no text
/// names uniquely, since a command could not name them either.
pub fn assignable(view: &View, me: &Me, codes: &ShareCodes, project: ProjectId) -> Vec<Assignable> {
    let mut mine = Vec::new();
    if let Some(current) = me.current {
        mine.push(Assignable {
            id: current,
            label: person_label(view, me, codes, project, current),
            value: "me".to_owned(),
        });
    }
    let mut others: Vec<_> = people_of(view, codes, Some(project))
        .into_iter()
        .filter(|(id, _)| !me.is_me(*id))
        .filter(|(id, _)| {
            view.people
                .get(&(project, *id))
                .is_none_or(|person| !person.left && !person.removed)
        })
        .filter_map(|(id, known)| {
            // A share code names one account; a name can be shared.
            known
                .codes
                .iter()
                .chain(&known.names)
                .find(|value| {
                    find_person(view, me, codes, Some(project), value)
                        .is_ok_and(|found| found == id)
                })
                .map(|value| Assignable {
                    id,
                    label: person_name(view, me, codes, project, id),
                    value: value.clone(),
                })
        })
        .collect();
    others.sort_by_key(|person| person.label.to_lowercase());
    mine.extend(others);
    mine
}

/// `tracker-share-1-abcde-fghij…`: enough of a share code to tell people
/// apart and to type as a prefix.
fn short_code(letters: &str) -> String {
    format!("{SHARE_CODE_PREFIX}{}-{}…", &letters[..5], &letters[5..10])
}

/// A person as `view` shows them: like `person_name`, with my own display
/// name too when a shared project has one, as `Ray (me)`.
pub fn person_label(
    view: &View,
    me: &Me,
    codes: &ShareCodes,
    project: ProjectId,
    id: AccountId,
) -> String {
    if me.is_me(id) {
        return display_name(view, project, id)
            .map_or_else(|| "me".to_owned(), |name| format!("{name} (me)"));
    }
    person_name(view, me, codes, project, id)
}

/// The person's name in `project`, else in any project: one name per person
/// per project, and they may differ.
fn display_name(view: &View, project: ProjectId, id: AccountId) -> Option<String> {
    view.people
        .get(&(project, id))
        .and_then(|person| person.name.clone())
        .or_else(|| display_name_anywhere(view, id))
}

fn unknown(id: AccountId) -> String {
    format!("unknown person ({})", &id.to_simple_string()[..8])
}

/// What the ops of the projects in scope say about each person.
#[derive(Default)]
struct Known {
    names: BTreeSet<String>,
    /// The share code letters of each account the person was invited as or
    /// is listed on a roster as.
    codes: BTreeSet<String>,
}

fn people_of(
    view: &View,
    codes: &ShareCodes,
    project: Option<ProjectId>,
) -> BTreeMap<AccountId, Known> {
    let mut people: BTreeMap<AccountId, Known> = BTreeMap::new();
    for person in view.people.values() {
        if project.is_some_and(|project| project != person.project) {
            continue;
        }
        let known = people.entry(person.id).or_default();
        known.names.extend(person.name.clone());
        known.codes.extend(
            person
                .invited
                .map(|invitation| invitation.account.share_code_letters()),
        );
    }
    for ((in_project, id), letters) in &codes.0 {
        if project.is_none_or(|project| project == *in_project) {
            people.entry(*id).or_default().codes.insert(letters.clone());
        }
    }
    people
}

/// The letters of a share code or of a prefix of one, as people type them:
/// with or without `tracker-share-1-`, dashes and spaces, in either case.
/// `None` for text that cannot be one.
fn share_code_letters(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    let body = lower.strip_prefix(SHARE_CODE_PREFIX).unwrap_or(&lower);
    let letters: String = body
        .chars()
        .filter(|character| *character != '-' && !character.is_ascii_whitespace())
        .collect();
    let valid = letters.len() >= SHARE_CODE_MIN_LETTERS
        && letters
            .chars()
            .all(|character| matches!(character, 'a'..='z' | '2'..='7'));
    // A whole code ends with a check over the account's letters; only those
    // name the person.
    valid.then(|| letters.chars().take(SHARE_CODE_LETTERS).collect())
}

fn candidate(view: &View, me: &Me, known: &Known, id: AccountId) -> String {
    let name = if me.is_me(id) {
        Some("me".to_owned())
    } else {
        known
            .names
            .iter()
            .next()
            .cloned()
            .or_else(|| display_name_anywhere(view, id))
    };
    match (name, known.codes.iter().next()) {
        (Some(name), Some(code)) => format!("{name} ({})", short_code(code)),
        (None, Some(code)) => short_code(code),
        (Some(name), None) => format!("{name} (share code not known)"),
        (None, None) => unknown(id),
    }
}

fn display_name_anywhere(view: &View, id: AccountId) -> Option<String> {
    view.people
        .values()
        .filter(|person| person.id == id)
        .find_map(|person| person.name.clone())
}

fn not_found(
    view: &View,
    me: &Me,
    project: Option<ProjectId>,
    value: &str,
    people: &BTreeMap<AccountId, Known>,
) -> String {
    let others = people.keys().any(|id| !me.is_me(*id));
    match project.and_then(|project| view.projects.get(&project)) {
        Some(project) if !others => format!(
            "no person {value:?} in project {}, which is not shared: its only person is me",
            project.name
        ),
        Some(project) => format!(
            "no person {value:?} in project {}; name a member by display name, me, or a share code prefix",
            project.name
        ),
        None => format!(
            "no person {value:?} in any project; name a member by display name, me, or a share code prefix"
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use tracker_core::{
        AccountId, Assignees, DeviceId, Hlc, Invitation, OpId, Person, Project, ProjectId,
        RankingMode, Stamp, SyncAccountId, View,
    };

    use super::{
        Me, ShareCodes, WithOthers, assignable, assignees, find_person, person_label, person_name,
        share_code_letters,
    };
    use crate::error::AppError;

    const SHARED: ProjectId = ProjectId::from_bytes([1; 16]);
    const OTHER: ProjectId = ProjectId::from_bytes([2; 16]);
    const PERSONAL: ProjectId = ProjectId::from_bytes([3; 16]);
    const ME: AccountId = AccountId::from_bytes([10; 16]);
    const FORMER: AccountId = AccountId::from_bytes([11; 16]);
    const DANA: AccountId = AccountId::from_bytes([20; 16]);
    const DANA_TOO: AccountId = AccountId::from_bytes([21; 16]);
    const LEE: AccountId = AccountId::from_bytes([22; 16]);

    fn me() -> Me {
        Me {
            current: Some(ME),
            ids: BTreeSet::from([ME, FORMER]),
        }
    }

    fn no_codes() -> ShareCodes {
        ShareCodes::default()
    }

    fn account(byte: u8) -> SyncAccountId {
        SyncAccountId::from_bytes([byte; 32])
    }

    fn person(project: ProjectId, id: AccountId, name: Option<&str>, code: Option<u8>) -> Person {
        let stamp = Stamp {
            hlc: Hlc::new(1, 0, DeviceId::from_bytes([0; 16])),
            op: OpId::from_bytes([0; 16]),
        };
        Person {
            project,
            id,
            name: name.map(str::to_owned),
            left: false,
            removed: false,
            invited: code.map(|byte| Invitation {
                account: account(byte),
                stamp,
            }),
            accepted: None,
        }
    }

    fn view() -> View {
        let project = |id, name: &str| Project {
            id,
            key: None,
            name: name.to_owned(),
            owner: ME,
            ranking: RankingMode::Computed,
            archived: false,
        };
        let people = [
            person(SHARED, ME, Some("Ray"), None),
            person(SHARED, DANA, Some("Dana"), Some(0x00)),
            person(SHARED, LEE, None, Some(0xff)),
            person(OTHER, DANA_TOO, Some("dana"), Some(0x88)),
        ];
        View {
            projects: [
                (SHARED, project(SHARED, "YouTube channel")),
                (OTHER, project(OTHER, "Garden")),
                (PERSONAL, project(PERSONAL, "Inbox")),
            ]
            .into_iter()
            .collect(),
            people: people
                .into_iter()
                .map(|person| ((person.project, person.id), person))
                .collect(),
            ..View::default()
        }
    }

    fn exit_code(error: &anyhow::Error) -> i32 {
        AppError::exit_code(error)
    }

    #[test]
    fn me_names_the_current_person_in_any_project() {
        for project in [Some(SHARED), Some(PERSONAL), None] {
            assert_eq!(
                find_person(&view(), &me(), &no_codes(), project, "me").expect("me"),
                ME
            );
            assert_eq!(
                find_person(&view(), &me(), &no_codes(), project, "ME").expect("me"),
                ME
            );
        }
        let error = find_person(&view(), &Me::default(), &no_codes(), Some(PERSONAL), "me")
            .expect_err("none");
        assert_eq!(exit_code(&error), 3);
    }

    #[test]
    fn a_display_name_matches_ignoring_case_within_the_project() {
        assert_eq!(
            find_person(&view(), &me(), &no_codes(), Some(SHARED), "DANA").expect("dana"),
            DANA
        );
        assert_eq!(
            find_person(&view(), &me(), &no_codes(), Some(OTHER), "Dana").expect("dana"),
            DANA_TOO
        );
        assert_eq!(
            find_person(&view(), &me(), &no_codes(), Some(SHARED), "ray").expect("my own name"),
            ME
        );
        assert_eq!(
            find_person(&view(), &me(), &no_codes(), Some(SHARED), " dana ").expect("trimmed"),
            DANA,
            "a name given to find a person is normalized"
        );
        // A prefix of a name is not a name.
        let error =
            find_person(&view(), &me(), &no_codes(), Some(SHARED), "Dan").expect_err("prefix");
        assert_eq!(exit_code(&error), 3);
    }

    #[test]
    fn a_name_two_people_share_is_ambiguous_and_lists_them() {
        let error = find_person(&view(), &me(), &no_codes(), None, "dana").expect_err("ambiguous");
        assert_eq!(exit_code(&error), 4);
        let message = error.to_string();
        assert!(
            message.contains("Dana (tracker-share-1-aaaaa-aaaaa…)"),
            "{message}"
        );
        assert!(message.contains("dana (tracker-share-1-"), "{message}");
        assert!(message.contains("share code prefix"), "{message}");
    }

    #[test]
    fn a_share_code_prefix_names_a_person_with_or_without_its_prefix() {
        let lee = account(0xff).share_code_letters();
        for value in [
            lee[..4].to_owned(),
            format!("tracker-share-1-{}-{}", &lee[..5], &lee[5..7]),
            lee[..6].to_uppercase(),
            format!("tracker-share-1-{lee}xyzw"),
        ] {
            assert_eq!(
                find_person(&view(), &me(), &no_codes(), Some(SHARED), &value).expect("lee"),
                LEE,
                "{value}"
            );
        }
        // Too short to be a prefix, and not a name.
        let error =
            find_person(&view(), &me(), &no_codes(), Some(SHARED), &lee[..3]).expect_err("short");
        assert_eq!(exit_code(&error), 3);
        // A code from another project's person is not a member here.
        let dana_too = account(0x88).share_code_letters();
        let error = find_person(&view(), &me(), &no_codes(), Some(SHARED), &dana_too[..8])
            .expect_err("not here");
        assert_eq!(exit_code(&error), 3);
    }

    #[test]
    fn a_share_code_on_the_roster_names_a_person_no_invitation_names() {
        const OWNER: AccountId = AccountId::from_bytes([30; 16]);
        let mut view = view();
        view.people
            .insert((SHARED, OWNER), person(SHARED, OWNER, Some("Kim"), None));
        let mut near = [0x00; 32];
        near[31] = 1;
        let codes: ShareCodes = [
            (SHARED, OWNER, account(0x44)),
            (SHARED, DANA, account(0x00)),
            (OTHER, ME, SyncAccountId::from_bytes(near)),
        ]
        .into_iter()
        .collect();
        let owner = account(0x44).share_code_letters();
        for value in [format!("tracker-share-1-{owner}"), owner[..6].to_owned()] {
            assert_eq!(
                find_person(&view, &me(), &codes, Some(SHARED), &value).expect("owner"),
                OWNER,
                "{value}"
            );
        }
        let error = find_person(&view, &me(), &no_codes(), Some(SHARED), &owner[..6])
            .expect_err("only the roster has it");
        assert_eq!(exit_code(&error), 3);
        // Dana's code from her invitation and from the roster is one person.
        let dana = account(0x00).share_code_letters();
        assert_eq!(
            find_person(&view, &me(), &codes, Some(SHARED), &dana[..6]).expect("dana"),
            DANA
        );
        // A prefix that fits two people is still refused.
        let error =
            find_person(&view, &me(), &codes, None, &dana[..6]).expect_err("ambiguous prefix");
        assert_eq!(exit_code(&error), 4);
        let offered = assignable(&view, &me(), &codes, SHARED);
        let owner = offered
            .iter()
            .find(|person| person.id == OWNER)
            .expect("the owner is offered");
        assert_eq!(
            find_person(&view, &me(), &codes, Some(SHARED), &owner.value).expect("resolves"),
            OWNER
        );
    }

    #[test]
    fn an_unknown_person_is_not_found_and_says_where() {
        let error =
            find_person(&view(), &me(), &no_codes(), Some(PERSONAL), "dana").expect_err("personal");
        assert_eq!(exit_code(&error), 3);
        assert!(
            error.to_string().contains("Inbox, which is not shared"),
            "{error}"
        );
        let error =
            find_person(&view(), &me(), &no_codes(), Some(SHARED), "zed").expect_err("unknown");
        assert_eq!(exit_code(&error), 3);
        assert!(error.to_string().contains("YouTube channel"), "{error}");
    }

    #[test]
    fn share_code_letters_accept_only_base32() {
        assert_eq!(share_code_letters("4k2m"), Some("4k2m".to_owned()));
        assert_eq!(
            share_code_letters("Tracker-Share-1-AB CD"),
            Some("abcd".to_owned())
        );
        assert_eq!(share_code_letters("abc"), None);
        assert_eq!(share_code_letters("a1b0"), None);
    }

    #[test]
    fn assignees_follow_the_flags_and_include_my_former_ids() {
        let view = view();
        assert_eq!(
            assignees(&view, &me(), &no_codes(), None, None, false).expect("mine"),
            Assignees::Me(BTreeSet::from([ME, FORMER]))
        );
        assert_eq!(
            assignees(&view, &me(), &no_codes(), None, None, true).expect("everyone"),
            Assignees::Everyone
        );
        assert_eq!(
            assignees(&view, &me(), &no_codes(), None, Some("me"), false).expect("for me"),
            Assignees::Person(BTreeSet::from([ME, FORMER]))
        );
        assert_eq!(
            assignees(&view, &me(), &no_codes(), Some(SHARED), Some("dana"), false)
                .expect("for dana"),
            Assignees::Person(BTreeSet::from([DANA]))
        );
    }

    #[test]
    fn assignable_people_put_me_first_and_each_resolve_to_themselves() {
        let mut view = view();
        let mut gone = person(SHARED, DANA_TOO, Some("Gone"), Some(0x44));
        gone.left = true;
        view.people.insert((SHARED, DANA_TOO), gone);
        let removed_id = AccountId::from_bytes([0x45; 16]);
        let mut removed = person(SHARED, removed_id, Some("Removed"), Some(0x45));
        removed.removed = true;
        view.people.insert((SHARED, removed_id), removed);
        let people = assignable(&view, &me(), &no_codes(), SHARED);
        let labels: Vec<_> = people.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Ray (me)", "Dana", "tracker-share-1-77777-77777…"],
            "people who left or were removed are not offered"
        );
        for person in &people {
            assert_eq!(
                find_person(&view, &me(), &no_codes(), Some(SHARED), &person.value)
                    .expect("resolves"),
                person.id
            );
        }
        let personal = assignable(&view, &me(), &no_codes(), PERSONAL);
        assert_eq!(personal.len(), 1, "an unshared project has only me");
        assert_eq!(personal[0].value, "me");
        assert!(assignable(&view, &Me::default(), &no_codes(), PERSONAL).is_empty());
    }

    #[test]
    fn people_are_named_for_output() {
        let view = view();
        assert_eq!(person_name(&view, &me(), &no_codes(), SHARED, FORMER), "me");
        assert_eq!(person_name(&view, &me(), &no_codes(), SHARED, DANA), "Dana");
        assert_eq!(
            person_name(&view, &me(), &no_codes(), SHARED, LEE),
            "tracker-share-1-77777-77777…"
        );
        assert_eq!(
            person_label(&view, &me(), &no_codes(), SHARED, ME),
            "Ray (me)"
        );
        assert_eq!(
            person_label(&view, &me(), &no_codes(), PERSONAL, FORMER),
            "me"
        );
        assert_eq!(
            person_name(
                &view,
                &me(),
                &no_codes(),
                SHARED,
                AccountId::from_bytes([0xab; 16])
            ),
            "unknown person (abababab)"
        );
    }

    #[test]
    fn a_project_has_others_while_its_roster_lists_a_current_member_besides_me() {
        let mut view = view();
        // My former ID on the roster is me.
        let mine = WithOthers::new(&view, &me(), [(SHARED, ME), (SHARED, FORMER)]);
        assert!(!mine.has_others(SHARED));
        let others = WithOthers::new(&view, &me(), [(SHARED, ME), (SHARED, DANA)]);
        assert!(others.has_others(SHARED));
        assert!(!others.has_others(PERSONAL), "no roster: only me");
        // Someone who left is listed still, and is not a member now.
        view.people.get_mut(&(SHARED, DANA)).expect("Dana").left = true;
        assert!(!WithOthers::new(&view, &me(), [(SHARED, ME), (SHARED, DANA)]).has_others(SHARED));
    }

    #[test]
    fn person_fields_show_where_they_say_something() {
        let task = |project, assignee| tracker_core::Task {
            number: None,
            id: tracker_core::TaskId::from_bytes([5; 16]),
            project,
            title: "Task".to_owned(),
            notes: None,
            status: tracker_core::TaskStatus::Pending,
            due: None,
            priority: None,
            labels: BTreeSet::new(),
            assignee,
            created: 1,
            started: None,
            completed: None,
            explicit_position: None,
            recurrence: None,
            occurrence_created: None,
        };
        let others = WithOthers::new(&view(), &me(), [(SHARED, DANA)]);
        for assignee in [None, Some(ME), Some(DANA)] {
            let shared = task(SHARED, assignee);
            assert!(others.shows_creator(&shared));
            assert!(others.shows_assignee(&me(), &shared), "{assignee:?}");
        }
        let personal = task(PERSONAL, None);
        assert!(!others.shows_creator(&personal));
        assert!(!others.shows_assignee(&me(), &personal));
        assert!(!others.shows_assignee(&me(), &task(PERSONAL, Some(FORMER))));
        assert!(
            others.shows_assignee(&me(), &task(PERSONAL, Some(DANA))),
            "a task left with someone else"
        );
    }

    /// The owner of a project shared with me was never invited, so only the
    /// roster has their share code, which names them until they say a name.
    #[test]
    fn an_owner_without_a_name_is_named_by_the_share_code_on_the_roster() {
        const OWNER: AccountId = AccountId::from_bytes([30; 16]);
        let mut view = view();
        view.people
            .insert((SHARED, OWNER), person(SHARED, OWNER, None, None));
        let codes: ShareCodes = [(SHARED, OWNER, account(0x44))].into_iter().collect();
        let owner = account(0x44).share_code_letters();
        let short = format!("tracker-share-1-{}-{}…", &owner[..5], &owner[5..10]);

        assert_eq!(person_name(&view, &me(), &codes, SHARED, OWNER), short);
        assert_eq!(person_label(&view, &me(), &codes, SHARED, OWNER), short);
        // The roster of another project names the same account too.
        assert_eq!(person_name(&view, &me(), &codes, OTHER, OWNER), short);
    }
}
