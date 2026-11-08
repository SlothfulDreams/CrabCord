//! Archiving and locking threads, in the steps the web client takes.

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction {
    Archive,
    Unarchive,
    Lock,
    Unlock,
}

/// The `PATCH /channels/{thread}` bodies for `action`, sent in order. A
/// locked state can't change while archived, so locking or unlocking an
/// archived thread unarchives it first and archives it again with the
/// change.
pub fn patches(action: ThreadAction, archived: bool) -> Vec<Value> {
    match action {
        ThreadAction::Archive => vec![json!({ "archived": true })],
        ThreadAction::Unarchive => vec![json!({ "archived": false })],
        ThreadAction::Lock | ThreadAction::Unlock => {
            let locked = action == ThreadAction::Lock;
            let mut steps = Vec::new();
            if archived {
                steps.push(json!({ "archived": false, "locked": !locked }));
            }
            steps.push(json!({ "locked": locked, "archived": archived }));
            steps
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locking_an_archived_thread_unarchives_it_first() {
        assert_eq!(
            [
                patches(ThreadAction::Lock, true),
                patches(ThreadAction::Lock, false),
                patches(ThreadAction::Archive, false),
            ],
            [
                vec![
                    json!({ "archived": false, "locked": false }),
                    json!({ "locked": true, "archived": true }),
                ],
                vec![json!({ "locked": true, "archived": false })],
                vec![json!({ "archived": true })],
            ]
        );
    }
}
