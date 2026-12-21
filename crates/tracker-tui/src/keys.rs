//! The keys, for the status bar and the help pop-up, by focused column.

use crate::app::Focus;

const MOVE: [(&str, &str); 11] = [
    ("h l / Tab", "previous / next column"),
    ("1 2 3 4", "jump to a column"),
    ("j k", "move down / up"),
    ("g G", "top / bottom"),
    ("Enter / Esc", "drill in / back"),
    ("+", "zoom the column"),
    ("x", "every action here, and export"),
    ("/", "find in titles and notes"),
    ("f", "filters and sort"),
    ("?", "this help"),
    ("q", "quit"),
];

pub fn help(focus: Focus) -> Vec<(&'static str, &'static str)> {
    let mut keys = MOVE.to_vec();
    match focus {
        Focus::Projects => {
            keys.splice(
                0..0,
                [
                    ("j k", "choose a project"),
                    ("n", "new project"),
                    ("r K", "rename / change key"),
                    ("R", "ranking: computed or explicit"),
                    ("X", "archive the project"),
                    (".", "show / hide archived projects"),
                    ("m", "move every open task to another project"),
                ],
            );
        }
        Focus::Views => {
            keys.splice(0..0, [("j k", "choose a view: Next or All")]);
        }
        Focus::Tasks | Focus::Detail => {
            keys.splice(
                0..0,
                [
                    ("a", "add a task (title only)"),
                    ("A", "add a task with every field"),
                    ("e", "edit the task"),
                    ("D", "dependencies: a add, x remove"),
                    ("m", "move to another project"),
                    ("J K", "move down / up (explicit ranking)"),
                    ("s d w", "start / done / wait"),
                    ("c o", "cancel / reopen"),
                ],
            );
        }
    }
    keys
}

pub fn hints(focus: Focus) -> String {
    let specific = match focus {
        Focus::Projects => "n new  r rename  K key  R ranking  X archive  . archived",
        Focus::Views => "j/k view  f filters",
        Focus::Tasks => "a add  s start  d done  w wait  c cancel  o reopen",
        Focus::Detail => "j/k scroll",
    };
    format!("{specific}  h/l column  + zoom  ? help  q quit")
}
