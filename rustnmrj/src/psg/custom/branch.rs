// Merge the initialized registers and tables on both firmware branch paths.
use super::{Bounds, Event, State};
use std::collections::{BTreeMap, BTreeSet};
use wasmi::{Caller, Error};

struct PathState {
    initialized: BTreeSet<i32>,
    bounds: BTreeMap<i32, Bounds>,
    tables: BTreeSet<u32>,
    receiver_modified: bool,
}

impl PathState {
    fn capture(state: &State<'_>) -> Self {
        Self {
            initialized: state.active_phases.clone(),
            bounds: state.registers.clone(),
            tables: state
                .tables
                .iter()
                .filter_map(|(&id, table)| table.written.is_some().then_some(id))
                .collect(),
            receiver_modified: state.receiver_modified,
        }
    }

    fn restore(self, state: &mut State<'_>) {
        state.active_phases = self.initialized;
        state.registers = self.bounds;
        for (id, table) in &mut state.tables {
            table.written = self.tables.contains(id).then_some(0);
        }
        state.receiver_modified = self.receiver_modified;
    }

    fn join(mut self, other: Self) -> Self {
        self.initialized
            .retain(|reg| other.initialized.contains(reg));
        self.bounds.retain(|reg, bounds| {
            let Some(other) = other.bounds.get(reg) else {
                return false;
            };
            *bounds = Bounds(bounds.0.min(other.0), bounds.1.max(other.1));
            true
        });
        self.tables.retain(|id| other.tables.contains(id));
        self.receiver_modified |= other.receiver_modified;
        self
    }
}

pub(super) struct ActiveBranch {
    register: i32,
    entry_or_then: PathState,
    has_else: bool,
}

pub(super) fn branch(
    mut caller: Caller<'_, State<'_>>,
    operation: i32,
    register: i32,
) -> Result<(), Error> {
    let state = caller.data_mut();
    match operation {
        0 | 1 => {
            if !state.hardware_loops.is_empty() {
                return Err(Error::new(
                    "400-MR real-time conditionals must be outside hardware loops",
                ));
            }
            if state.conditionals.len() == 5
                || state
                    .conditionals
                    .iter()
                    .any(|frame| frame.register == register)
                || !(matches!(register, 2 | 9 | 13 | 23 | 26..=29)
                    || state.active_phases.contains(&register))
            {
                return Err(Error::new(
                    "Invalid register or nesting in C PSG real-time conditional",
                ));
            }
            state.conditionals.push(ActiveBranch {
                register,
                entry_or_then: PathState::capture(state),
                has_else: false,
            });
            state.emit(Event::ConditionalBegin {
                register: register as u32,
                even: operation == 1,
            })
        }
        2 | 3 => {
            let mut frame = state
                .conditionals
                .pop()
                .filter(|frame| frame.register == register)
                .ok_or_else(|| Error::new("Mismatched C PSG real-time conditional"))?;
            let branch = PathState::capture(state);
            if operation == 3 {
                branch.join(frame.entry_or_then).restore(state);
                return state.emit(Event::ConditionalEnd);
            }
            if frame.has_else {
                return Err(Error::new("Duplicate elsenz() in C PSG conditional"));
            }
            std::mem::replace(&mut frame.entry_or_then, branch).restore(state);
            frame.has_else = true;
            state.conditionals.push(frame);
            state.emit(Event::ConditionalElse)
        }
        _ => Err(Error::new("Invalid C PSG conditional operation")),
    }
}
