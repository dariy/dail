//! The action table (FLOW-6): what each action ID of the kept frames does.
//!
//! An action keeps its ID while it stays on screen: a frame gives an action that one of the
//! [`KEPT_FRAMES`] newest frames already showed (the same [`Act`] in the same [`Scope`]) that
//! frame's ID, so a tap on a frame some builds old still runs, and two frames over one state are
//! equal but for their revision. An ID is never given to another action, and is unique within a
//! frame (the apps key list items by it). An ID that no kept frame shows is forgotten.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use super::{Act, KEPT_FRAMES};
use crate::frame::ActionId;

/// What an action's meaning hangs on beyond its [`Act`]: a step of the palette or of the setup
/// means something else once the step has changed (`Choice::Yes`, *Next*). Such an action keeps
/// its ID only within its step, and runs only while the newest frame shows that step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Scope {
    /// The action names what it acts on.
    Free,
    /// A row or Back of the palette, at this step ([`Steps::palette`]).
    Palette(Option<u64>),
    /// A button of the setup, at this step ([`Steps::setup`]).
    Setup(Option<u64>),
}

/// The steps a frame shows, but for its action IDs and what is typed in a field: two frames with
/// the same value show the same step and the same rows, so a row or a button of the one means the
/// same in the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Steps {
    /// The palette's prompt, query, sections and rows, while open.
    pub(super) palette: Option<u64>,
    /// The setup's title and step, or *Connect to a dail server* over it, while open.
    pub(super) setup: Option<u64>,
}

impl Steps {
    /// The scope `act` has under these steps.
    pub(super) const fn scope(self, act: &Act) -> Scope {
        match act {
            Act::Choose(_) | Act::PaletteBack => Scope::Palette(self.palette),
            Act::Setup(_) => Scope::Setup(self.setup),
            _ => Scope::Free,
        }
    }
}

/// The hash of `value` (a step's text), with the standard hasher's fixed keys.
pub(super) fn digest(value: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// An ID's action, and the newest frame that showed it.
#[derive(Debug)]
struct Entry {
    act: Act,
    scope: Scope,
    seen: u64,
}

/// The action IDs of the [`KEPT_FRAMES`] newest frames.
#[derive(Debug)]
pub(super) struct Table {
    entries: HashMap<ActionId, Entry>,
    /// The IDs by [`fingerprint`] of their action, oldest first: the lookup of [`Table::give`].
    index: HashMap<u64, Vec<ActionId>>,
    /// The IDs the frame being built has given.
    given: HashSet<ActionId>,
    /// Per fingerprint, how far the frame being built has given its bucket's IDs: a frame walks
    /// each bucket once (mail can hold thousands of links to one target).
    cursors: HashMap<u64, usize>,
    /// The number of the frame being built.
    frame: u64,
    next: ActionId,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            index: HashMap::new(),
            given: HashSet::new(),
            cursors: HashMap::new(),
            frame: 0,
            next: 1,
        }
    }
}

impl Table {
    /// A new frame: forgets the IDs that none of the kept frames (this one included) shows.
    pub(super) fn begin(&mut self) {
        self.frame += 1;
        self.given.clear();
        self.cursors.clear();
        let frame = self.frame;
        let kept = KEPT_FRAMES as u64;
        let before = self.entries.len();
        self.entries.retain(|_, entry| entry.seen + kept > frame);
        if self.entries.len() != before {
            let entries = &self.entries;
            self.index.retain(|_, ids| {
                ids.retain(|id| entries.contains_key(id));
                !ids.is_empty()
            });
        }
    }

    /// The ID of `act` in the frame being built: the one a kept frame gave it, else a new one.
    pub(super) fn give(&mut self, act: Act, scope: Scope) -> ActionId {
        let print = fingerprint(&act, scope);
        let kept = self.index.get(&print).and_then(|ids| {
            // Skip the IDs this frame has given already (a bucket's IDs go out in order).
            let cursor = self.cursors.entry(print).or_default();
            while ids.get(*cursor).is_some_and(|id| self.given.contains(id)) {
                *cursor += 1;
            }
            // The first is the one but for a hash collision.
            ids.get(*cursor..)?.iter().copied().find(|id| {
                !self.given.contains(id)
                    && self
                        .entries
                        .get(id)
                        .is_some_and(|e| e.scope == scope && e.act == act)
            })
        });
        let id = match kept {
            Some(id) => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.seen = self.frame;
                }
                id
            }
            None => {
                let id = self.fresh();
                self.entries.insert(
                    id,
                    Entry {
                        act,
                        scope,
                        seen: self.frame,
                    },
                );
                self.index.entry(print).or_default().push(id);
                id
            }
        };
        self.given.insert(id);
        id
    }

    /// What `id` does, and its scope, while a kept frame shows it.
    pub(super) fn get(&self, id: ActionId) -> Option<(&Act, Scope)> {
        self.entries.get(&id).map(|e| (&e.act, e.scope))
    }

    /// An ID no kept frame has, and none had before (IDs grow; 0 is never one).
    fn fresh(&mut self) -> ActionId {
        loop {
            let id = self.next;
            self.next = self.next.wrapping_add(1).max(1);
            // After a wrap, an action that stayed on screen since may still hold an ID.
            if !self.entries.contains_key(&id) {
                return id;
            }
        }
    }
}

/// The key of the lookup: the hash of the action's `Debug` text and its scope. `Act` holds
/// commands, and `Command` has no `Hash` (`set_setting` carries a JSON value), but its `Debug` is
/// deterministic, so an action prints the same in every frame. Two actions that hash alike (a
/// `Secret` prints redacted) are told apart by `==`; an equal pair that printed otherwise would
/// only get a new ID.
fn fingerprint(act: &Act, scope: Scope) -> u64 {
    use std::fmt::Write as _;
    /// Feeds formatted text into a hasher, without building the string.
    struct Feed<'a>(&'a mut std::collections::hash_map::DefaultHasher);
    impl std::fmt::Write for Feed<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0.write(s.as_bytes());
            Ok(())
        }
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    scope.hash(&mut hasher);
    // Writing into a hasher cannot fail.
    if write!(Feed(&mut hasher), "{act:?}").is_err() {
        return 0;
    }
    hasher.finish()
}
