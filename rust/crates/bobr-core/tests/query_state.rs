//! Journals of inputs and intents for the transitions recorded in BOBR-60.

use bobr_core::query_state::{Id, Input, Intent, Outcome, Phase, Query};

fn id(page: u32) -> Id {
    Id {
        generation: 1,
        operation: 2,
        page,
    }
}

fn query(keep_open: bool) -> Query {
    Query::new(1, 2, keep_open, 2)
}

#[track_caller]
fn run(query: &mut Query, journal: &[(Input, &[Intent])]) {
    for (step, (input, expected)) in journal.iter().enumerate() {
        assert_eq!(query.apply(*input), *expected, "step {step}: {input:?}");
    }
}

use Input::{Block, Cancel, Close, ConnectionLost, Failed, NextPage, Start, Taken};
use Intent::{CancelStatement, Publish, ReadMore, Release, Report};

const P0: Id = Id {
    generation: 1,
    operation: 2,
    page: 0,
};

fn execute(page: u32) -> Intent {
    Intent::Execute {
        id: id(page),
        blocks: 2,
    }
}

fn returned(page: u32, more: bool) -> Input {
    Input::Returned { id: id(page), more }
}

const DONE: Intent = Report(Outcome::Completed);
const CANCELED: Intent = Report(Outcome::Canceled { applied: false });

#[test]
fn start_pages_and_completion() {
    let mut q = query(false);
    run(
        &mut q,
        &[
            (Start, &[execute(0)]),
            (Start, &[]),
            (Block(P0), &[Publish(P0)]),
            (Taken(P0), &[ReadMore(P0)]),
            (returned(0, true), &[Release(P0)]),
            (NextPage, &[execute(1)]),
            (Block(P0), &[]),
            (returned(0, false), &[]),
            (returned(1, false), &[Release(id(1)), DONE]),
            (returned(1, false), &[]),
            (NextPage, &[]),
            (Cancel, &[]),
            (Close, &[]),
        ],
    );
    assert_eq!(q.phase(), Phase::Over);
}

#[test]
fn cancel_before_rows_and_twice() {
    run(
        &mut query(false),
        &[
            (Start, &[execute(0)]),
            (Cancel, &[CancelStatement(P0)]),
            (Cancel, &[]),
            (Block(P0), &[]),
            (Failed(P0), &[Release(P0), CANCELED]),
            (Failed(P0), &[]),
        ],
    );
}

#[test]
fn cancel_too_late_tells_that_the_change_is_applied() {
    run(
        &mut query(false),
        &[
            (Start, &[execute(0)]),
            (Cancel, &[CancelStatement(P0)]),
            (
                returned(0, false),
                &[Release(P0), Report(Outcome::Canceled { applied: true })],
            ),
        ],
    );
}

#[test]
fn error_after_some_blocks() {
    run(
        &mut query(true),
        &[
            (Start, &[execute(0)]),
            (Block(P0), &[Publish(P0)]),
            (Block(P0), &[Publish(P0)]),
            (Failed(P0), &[Release(P0), Report(Outcome::Failed)]),
            (Taken(P0), &[]),
        ],
    );
}

#[test]
fn a_block_without_credit_stops_the_query() {
    run(
        &mut query(false),
        &[
            (Start, &[execute(0)]),
            (Block(P0), &[Publish(P0)]),
            (Block(P0), &[Publish(P0)]),
            (Block(P0), &[Report(Outcome::Failed), CancelStatement(P0)]),
            (Block(P0), &[]),
            (Taken(P0), &[]),
            (Cancel, &[]),
            (returned(0, false), &[Release(P0)]),
        ],
    );
}

#[test]
fn blocks_not_taken_reduce_the_credit_of_the_next_page() {
    run(
        &mut query(false),
        &[
            (Start, &[execute(0)]),
            (Block(P0), &[Publish(P0)]),
            (returned(0, true), &[Release(P0)]),
            (
                NextPage,
                &[Intent::Execute {
                    id: id(1),
                    blocks: 1,
                }],
            ),
        ],
    );
}

#[test]
fn closing_the_editor_publishes_and_reports_nothing() {
    run(
        &mut query(false),
        &[
            (Start, &[execute(0)]),
            (Close, &[CancelStatement(P0)]),
            (Close, &[]),
            (Cancel, &[]),
            (Block(P0), &[]),
            (Failed(P0), &[Release(P0)]),
        ],
    );
}

#[test]
fn a_lost_connection_leaves_the_outcome_unknown_and_executes_nothing() {
    run(
        &mut query(false),
        &[
            (Start, &[execute(0)]),
            (ConnectionLost(P0), &[Release(P0), Report(Outcome::Unknown)]),
            (Start, &[]),
            (NextPage, &[]),
        ],
    );
}

#[test]
fn keep_statement_open_releases_on_next_page_close_and_loss() {
    run(
        &mut query(true),
        &[
            (Start, &[execute(0)]),
            (returned(0, true), &[]),
            (NextPage, &[Release(P0), execute(1)]),
            (returned(1, false), &[DONE]),
            (Close, &[Release(id(1))]),
            (Close, &[]),
        ],
    );
    run(
        &mut query(true),
        &[
            (Start, &[execute(0)]),
            (returned(0, true), &[]),
            (ConnectionLost(P0), &[Report(Outcome::Failed), Release(P0)]),
            (NextPage, &[]),
        ],
    );
}

#[test]
fn inputs_of_another_connection_or_query_change_nothing() {
    let mut q = query(false);
    q.apply(Start);
    for other in [
        Id {
            generation: 0,
            ..P0
        },
        Id { operation: 3, ..P0 },
    ] {
        run(
            &mut q,
            &[
                (Block(other), &[]),
                (
                    Input::Returned {
                        id: other,
                        more: false,
                    },
                    &[],
                ),
                (Failed(other), &[]),
                (ConnectionLost(other), &[]),
                (Taken(other), &[]),
            ],
        );
    }
    assert_eq!(q.phase(), Phase::Running);
}

/// Random orders of inputs, the same on every machine, keep the promises of the module.
#[test]
fn any_order_of_inputs_keeps_the_promises() {
    let mut seed: u64 = 60;
    let mut next = |bound: u64| {
        // xorshift64
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % bound
    };
    for round in 0..50_000 {
        let mut q = query(next(2) == 0);
        let (mut executed, mut released, mut reports, mut cancels) = (0, 0, 0, 0);
        let (mut canceled, mut closed) = (false, false);
        let mut page = 0;
        for _ in 0..40 {
            let at = id(page);
            let input = match next(10) {
                0 => Start,
                1 => NextPage,
                2 => Cancel,
                3 => Close,
                4 => Taken(at),
                5 => Block(at),
                6 => returned(page, next(2) == 0),
                7 => Failed(at),
                8 => ConnectionLost(at),
                _ => Block(id(page.saturating_sub(1))),
            };
            canceled |= input == Cancel && q.phase() == Phase::Running;
            closed |= input == Close;
            for intent in q.apply(input) {
                match intent {
                    Intent::Execute { id, .. } => {
                        assert!(matches!(input, Start | NextPage), "round {round}");
                        assert_eq!(executed, released, "round {round}: two statements");
                        executed += 1;
                        page = id.page;
                        canceled = false;
                        cancels = 0;
                    }
                    Release(_) => released += 1,
                    Report(_) => {
                        assert!(!closed, "round {round}");
                        reports += 1;
                    }
                    Publish(_) => assert!(!canceled && !closed, "round {round}"),
                    CancelStatement(_) => cancels += 1,
                    ReadMore(_) => {}
                }
                assert!(released <= executed, "round {round}: released twice");
                assert!(reports <= 1 && cancels <= 1, "round {round}");
            }
        }
        // Whatever happened, closing and the return of the last call release the statement
        for input in [Close, Failed(id(page))] {
            released += q
                .apply(input)
                .iter()
                .filter(|i| matches!(i, Release(_)))
                .count();
        }
        assert_eq!(executed, released, "round {round}");
    }
}
