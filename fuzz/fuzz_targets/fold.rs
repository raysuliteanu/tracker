//! A set of ops from several devices and members, folded into a view. The
//! fold never fails, the order and repetition of the ops do not change the
//! view, and folding only the ops of a linked group of entities gives those
//! entities the state the whole log gives them, which the store relies on
//! when it refolds only what an op affects.

#![no_main]

use std::collections::{BTreeSet, HashSet};

use libfuzzer_sys::fuzz_target;
use tracker_core::{Entity, Op, View, affected_entities, decode_op, fold};
use tracker_fuzz::compact_ops;

fuzz_target!(|data: &[u8]| {
    // Sync refuses a second, different op under an ID it holds, so a log has
    // one op per ID.
    let mut ids = HashSet::new();
    let ops: Vec<Op> = compact_ops(data)
        .into_iter()
        .filter(|op| ids.insert(op.id))
        .collect();
    for op in &ops {
        let _ = decode_op(op);
    }

    let view = fold(&ops).expect("the fold skips what it cannot apply");
    let reversed: Vec<Op> = ops.iter().rev().cloned().collect();
    assert_eq!(fold(&reversed).expect("same ops"), view);
    let repeated: Vec<Op> = ops.iter().chain(&ops).cloned().collect();
    assert_eq!(fold(&repeated).expect("same ops"), view);

    let groups = linked_groups(&ops);
    for (entities, members) in &groups {
        let part = fold(members).expect("a subset of the ops");
        for entity in entities {
            assert_eq!(
                state(&part, *entity),
                state(&view, *entity),
                "{entity:?} differs when only its linked ops are folded"
            );
        }
        for entity in held(&part) {
            assert!(
                entities.contains(&entity),
                "folding a group's ops gives {entity:?}, which is not in the group"
            );
        }
    }
    for entity in held(&view) {
        assert!(
            groups
                .iter()
                .any(|(entities, _)| entities.contains(&entity)),
            "no op lists {entity:?} as affected, but the fold holds it"
        );
    }
});

/// The ops grouped as `affected_entities` links them, as the store's refold
/// collects them.
fn linked_groups(ops: &[Op]) -> Vec<(BTreeSet<Entity>, Vec<Op>)> {
    let mut groups: Vec<(BTreeSet<Entity>, Vec<Op>)> = Vec::new();
    for op in ops {
        let mut entities = affected_entities(op);
        if entities.is_empty() {
            continue;
        }
        let mut members = vec![op.clone()];
        groups.retain_mut(|(other, other_ops)| {
            if other.is_disjoint(&entities) {
                return true;
            }
            entities.append(other);
            members.append(other_ops);
            false
        });
        groups.push((entities, members));
    }
    groups
}

fn held(view: &View) -> Vec<Entity> {
    view.projects
        .keys()
        .map(|id| Entity::Project(*id))
        .chain(view.tasks.keys().map(|id| Entity::Task(*id)))
        .collect()
}

/// Everything the view holds for one entity, as the store keeps it per entity.
fn state(view: &View, entity: Entity) -> String {
    match entity {
        Entity::Project(id) => format!(
            "{:?} {:?} {:?} {:?} {:?}",
            view.projects.get(&id),
            view.project_meta
                .iter()
                .filter(|(key, _)| key.0 == id)
                .collect::<Vec<_>>(),
            view.former_keys.get(&id),
            view.people
                .iter()
                .filter(|(key, _)| key.0 == id)
                .collect::<Vec<_>>(),
            view.person_meta
                .iter()
                .filter(|(key, _)| key.0 == id)
                .collect::<Vec<_>>(),
        ),
        Entity::Task(id) => format!(
            "{:?} {:?} {:?} {:?} {:?} {:?}",
            view.tasks.get(&id),
            view.task_meta
                .iter()
                .filter(|(key, _)| key.0 == id)
                .collect::<Vec<_>>(),
            view.labels
                .iter()
                .filter(|(key, _)| key.0 == id)
                .collect::<Vec<_>>(),
            view.dependencies
                .iter()
                .filter(|(key, _)| key.0 == id)
                .collect::<Vec<_>>(),
            view.former_numbers.get(&id),
            view.creators.get(&id),
        ),
    }
}
