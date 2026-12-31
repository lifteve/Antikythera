//! Managed room policy only. HTTP tests cover the actual relay and token binding.
use stateright::{Checker, Model, Property};

// One bit per identity. The owner is the first registered profile.
type Members = u8;
const OWNER: Members = 1;
const PEOPLE: [Members; 3] = [OWNER, 2, 4];
const ALL: Members = 0b111;

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct Room {
    deleted: bool,
    approved: Members,
    registered: Members,
    live: Members,
    active: Members,   // zero before the first key epoch
    audience: Members, // zero until the single attachment is published
    removed: Members,  // witness a removal after publication
}

impl Room {
    fn participants(self) -> Members {
        self.live & self.active
    }

    fn readers(self) -> Members {
        self.participants() & self.audience
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    Delete(Members),
    Login(Members),
    Invalidate(Members),
    Rotate(Members, Members),
    Publish(Members),
}

struct Access;

impl Model for Access {
    type State = Room;
    type Action = Action;

    fn init_states(&self) -> Vec<Room> {
        // Explore every fixed approval set containing the owner.
        (0..=ALL)
            .filter(|set| set & OWNER != 0)
            .map(|approved| Room {
                deleted: false,
                approved,
                registered: OWNER,
                live: OWNER,
                active: 0,
                audience: 0,
                removed: 0,
            })
            .collect()
    }

    fn actions(&self, _: &Room, actions: &mut Vec<Action>) {
        for who in PEOPLE {
            actions.extend([
                Action::Delete(who),
                Action::Login(who),
                Action::Invalidate(who),
                Action::Publish(who),
            ]);
            actions.extend((0..=ALL).map(|members| Action::Rotate(who, members)));
        }
    }

    fn next_state(&self, state: &Room, action: Action) -> Option<Room> {
        if state.deleted {
            return None;
        }
        let mut next = *state;
        match action {
            Action::Delete(who) if who == OWNER && state.live & who != 0 => {
                next.deleted = true;
                next.live = 0;
                next.registered = 0;
                next.active = 0;
                next.audience = 0;
            }
            Action::Login(who) if state.approved & who != 0 => {
                next.registered |= who;
                next.live |= who;
            }
            // Grant expiry or account key rotation. Membership survives.
            Action::Invalidate(who) => next.live &= !who,
            Action::Rotate(who, members)
                if who == OWNER
                    && state.live & who != 0
                    && members & OWNER != 0
                    && members & !state.registered == 0 =>
            {
                next.removed |= state.readers() & !members;
                next.active = members;
            }
            Action::Publish(who) if state.audience == 0 && state.participants() & who != 0 => {
                next.audience = state.active;
            }
            _ => return None,
        }
        (next != *state).then_some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::<Self>::always("only the live owner can delete", |m, s| {
                PEOPLE.into_iter().all(|who| {
                    m.next_state(s, Action::Delete(who))
                        .is_none_or(|next| who == OWNER && s.live & OWNER != 0 && next.deleted)
                })
            }),
            Property::<Self>::always("deleted rooms stay closed", |m, s| {
                !s.deleted
                    || (s.registered | s.live | s.active | s.audience == 0
                        && m.next_states(s).is_empty())
            }),
            Property::<Self>::sometimes("a populated room can be deleted", |m, s| {
                s.audience != 0 && m.next_state(s, Action::Delete(OWNER)).is_some()
            }),
            Property::<Self>::always("only approved profiles register", |_, s| {
                s.registered & !s.approved == 0 && (s.live | s.active) & !s.registered == 0
            }),
            Property::<Self>::always("only the live owner can change epochs", |m, s| {
                PEOPLE.into_iter().all(|who| {
                    (who == OWNER && s.live & OWNER != 0)
                        || (0..=ALL)
                            .all(|members| m.next_state(s, Action::Rotate(who, members)).is_none())
                })
            }),
            Property::<Self>::always("data access requires current membership", |_, s| {
                (s.participants() | s.readers()) & !s.active == 0
            }),
            Property::<Self>::always(
                "publication fixes the audience at the active epoch",
                |m, s| {
                    PEOPLE.into_iter().all(|who| {
                        m.next_state(s, Action::Publish(who)).is_none_or(|next| {
                            s.audience == 0
                                && s.live & s.active & who != 0
                                && next.audience == s.active
                        })
                    })
                },
            ),
            Property::<Self>::always("no historical access for late joiners", |m, s| {
                s.readers() & !s.audience == 0
                    && (s.audience == 0
                        || m.next_states(s)
                            .iter()
                            .all(|next| next.deleted || next.audience == s.audience))
            }),
            Property::<Self>::always("invalidation cuts off data access", |m, s| {
                PEOPLE.into_iter().all(|who| {
                    let next = m.next_state(s, Action::Invalidate(who)).unwrap_or(*s);
                    (next.live | next.participants() | next.readers()) & who == 0
                })
            }),
            Property::<Self>::sometimes("a late joiner can participate", |_, s| {
                s.audience != 0 && s.participants() & !s.audience != 0
            }),
            Property::<Self>::sometimes("an original reader can rejoin and resume", |_, s| {
                s.readers() & s.removed != 0
            }),
        ]
    }
}

#[test]
fn managed_room_access() {
    let checker = Access.checker().spawn_bfs().join();
    checker.assert_properties();
    println!("{} reachable room states", checker.unique_state_count());
}
