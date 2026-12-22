//! Every test orders the threads with channels, not with sleeps.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use bobr_core::events::{Event, Outcome, Progress};
use bobr_core::jobs::{Context, Dispatcher, Handle, Limits, Rejected};
use bobr_core::{Error, ErrorCode};

/// Long enough that only a defect can reach it.
const WAIT: Duration = Duration::from_secs(20);

fn dispatcher(workers: usize, queued: usize, events: usize) -> Dispatcher {
    Dispatcher::new(
        "test",
        Limits {
            workers,
            queued,
            events,
        },
    )
    .unwrap()
}

/// A job that reports its start and returns when the test says so.
fn held(dispatcher: &Dispatcher) -> (Handle<u32>, Receiver<()>, Sender<()>) {
    let (started_tx, started) = channel();
    let (release, released) = channel::<()>();
    let handle = dispatcher
        .submit(
            0,
            || {},
            move |_: &Context<u32>| {
                started_tx.send(()).unwrap();
                released.recv_timeout(WAIT).unwrap();
                Ok(())
            },
        )
        .unwrap();
    (handle, started, release)
}

fn outcome(handle: &Handle<u32>) -> Outcome {
    match handle.next_timeout(WAIT) {
        Some(Event::Finished(outcome)) => outcome,
        other => panic!("expected the end of the job, got {other:?}"),
    }
}

#[test]
fn completes_with_data_progress_and_one_final_state() {
    let dispatcher = dispatcher(1, 0, 4);
    let notified = Arc::new(AtomicUsize::new(0));
    let count = notified.clone();
    let handle = dispatcher
        .submit(
            7,
            move || {
                count.fetch_add(1, Ordering::SeqCst);
            },
            |job: &Context<u32>| {
                assert_eq!(job.generation(), 7);
                job.publish(1).unwrap();
                job.progress(1, Some(2));
                job.publish(2).unwrap();
                Ok(())
            },
        )
        .unwrap();
    assert!(matches!(handle.next_timeout(WAIT), Some(Event::Data(1))));
    assert!(matches!(handle.next_timeout(WAIT), Some(Event::Data(2))));
    assert!(matches!(outcome(&handle), Outcome::Completed));
    assert_eq!(dispatcher.shutdown(WAIT), 0);
    assert_eq!(
        handle.progress(),
        Some(Progress {
            done: 1,
            total: Some(2)
        })
    );
    assert_eq!(notified.load(Ordering::SeqCst), 4);
    // Cancel after the end changes nothing
    handle.cancel();
    assert!(handle.try_next().is_none());
}

#[test]
fn cancel_before_start_never_runs_the_work_and_frees_its_resources() {
    let dispatcher = dispatcher(1, 1, 1);
    let (_first, started, release) = held(&dispatcher);
    started.recv_timeout(WAIT).unwrap();
    let resource = Arc::new(());
    let owned = resource.clone();
    let queued = dispatcher
        .submit(
            0,
            || {},
            move |_: &Context<u32>| {
                drop(owned);
                panic!("must not run")
            },
        )
        .unwrap();
    queued.cancel();
    queued.cancel();
    assert!(matches!(outcome(&queued), Outcome::Canceled));
    assert!(queued.try_next().is_none());
    assert_eq!(Arc::strong_count(&resource), 1);
    // The queue slot is free again
    assert!(
        dispatcher
            .submit(0, || {}, |_: &Context<u32>| Ok(()))
            .is_ok()
    );
    release.send(()).unwrap();
}

#[test]
fn cancel_while_running_hides_data_runs_the_hook_once_and_wins_over_the_result() {
    let dispatcher = dispatcher(1, 0, 4);
    let (ready_tx, ready) = channel();
    let (hook_tx, hooked) = channel();
    let (late_tx, late) = channel();
    let (interrupt, interrupted) = channel::<()>();
    let handle = dispatcher
        .submit(
            0,
            || {},
            move |job: &Context<u32>| {
                job.publish(1).unwrap();
                let _hook = job.on_cancel(move || {
                    hook_tx.send(()).unwrap();
                    interrupt.send(()).unwrap();
                });
                ready_tx.send(()).unwrap();
                // The blocking call that only the hook ends
                interrupted.recv_timeout(WAIT).unwrap();
                late_tx.send((job.is_canceled(), job.publish(2))).unwrap();
                Err(Error::new(ErrorCode::Database, "canceled by the server"))
            },
        )
        .unwrap();
    ready.recv_timeout(WAIT).unwrap();
    handle.cancel();
    handle.cancel();
    let (canceled, publish) = late.recv_timeout(WAIT).unwrap();
    assert!(canceled);
    assert!(publish.is_err());
    // Neither the queued result nor the late one reaches the consumer
    assert!(matches!(outcome(&handle), Outcome::Canceled));
    assert!(handle.try_next().is_none());
    hooked.recv_timeout(WAIT).unwrap();
    assert!(hooked.recv_timeout(WAIT).is_err(), "the hook ran twice");
}

#[test]
fn a_hook_is_gone_with_its_guard_and_runs_at_once_on_a_canceled_job() {
    let dispatcher = dispatcher(1, 0, 1);
    let (ready_tx, ready) = channel();
    let (go, gone) = channel::<()>();
    let (ran_tx, ran) = channel();
    let handle = dispatcher
        .submit(
            0,
            || {},
            move |job: &Context<u32>| {
                let removed = ran_tx.clone();
                drop(job.on_cancel(move || removed.send("removed").unwrap()));
                ready_tx.send(()).unwrap();
                gone.recv_timeout(WAIT).unwrap();
                let _late = job.on_cancel(move || ran_tx.send("late").unwrap());
                Ok(())
            },
        )
        .unwrap();
    ready.recv_timeout(WAIT).unwrap();
    handle.cancel();
    go.send(()).unwrap();
    assert_eq!(ran.recv_timeout(WAIT), Ok("late"));
    // Every sender is dropped by now, so nothing else can arrive
    assert!(ran.recv_timeout(WAIT).is_err());
}

#[test]
fn a_slow_consumer_blocks_the_producer_and_closing_releases_it() {
    let dispatcher = dispatcher(1, 0, 2);
    let (published_tx, published) = channel();
    let handle = dispatcher
        .submit(
            0,
            || {},
            move |job: &Context<u32>| {
                for i in 0..1000 {
                    if job.publish(i).is_err() {
                        published_tx.send(None).unwrap();
                        break;
                    }
                    published_tx.send(Some(i)).unwrap();
                }
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(published.recv_timeout(WAIT), Ok(Some(0)));
    assert_eq!(published.recv_timeout(WAIT), Ok(Some(1)));
    // The queue is full: the producer waits for the consumer
    assert!(published.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(matches!(handle.next_timeout(WAIT), Some(Event::Data(0))));
    assert_eq!(published.recv_timeout(WAIT), Ok(Some(2)));
    // The window closes
    drop(handle);
    assert_eq!(published.recv_timeout(WAIT), Ok(None));
    assert_eq!(dispatcher.shutdown(WAIT), 0);
}

#[test]
fn rejects_when_exhausted_and_recovers() {
    let dispatcher = dispatcher(2, 1, 1);
    let (first, started1, release1) = held(&dispatcher);
    let (_second, started2, release2) = held(&dispatcher);
    started1.recv_timeout(WAIT).unwrap();
    started2.recv_timeout(WAIT).unwrap();
    let (third, started3, release3) = held(&dispatcher);
    let refused = dispatcher.submit(0, || {}, |_: &Context<u32>| Ok(()));
    assert_eq!(refused.err(), Some(Rejected::Full));
    release1.send(()).unwrap();
    assert!(matches!(outcome(&first), Outcome::Completed));
    started3.recv_timeout(WAIT).unwrap();
    release2.send(()).unwrap();
    release3.send(()).unwrap();
    assert!(matches!(outcome(&third), Outcome::Completed));
}

#[test]
fn shutdown_cancels_everything_and_does_not_hang_on_a_stuck_job() {
    let dispatcher = dispatcher(1, 1, 1);
    let (stuck, started, release) = held(&dispatcher);
    started.recv_timeout(WAIT).unwrap();
    let (queued, _, _queued_release) = held(&dispatcher);
    assert_eq!(dispatcher.shutdown(Duration::from_millis(50)), 1);
    assert!(matches!(outcome(&queued), Outcome::Canceled));
    // The stuck job has no final state yet
    assert!(!stuck.is_finished());
    let refused = dispatcher.submit(0, || {}, |_: &Context<u32>| Ok(()));
    assert_eq!(refused.err(), Some(Rejected::ShutDown));
    release.send(()).unwrap();
    assert!(matches!(outcome(&stuck), Outcome::Canceled));
    assert_eq!(dispatcher.shutdown(WAIT), 0);
}

#[test]
fn failures_and_panics_end_one_job_and_keep_the_worker() {
    let dispatcher = dispatcher(1, 2, 1);
    let failed = dispatcher
        .submit(
            0,
            || {},
            |_: &Context<u32>| Err(Error::new(ErrorCode::Database, "no table")),
        )
        .unwrap();
    let panicked = dispatcher
        .submit(0, || {}, |_: &Context<u32>| panic!("defect"))
        .unwrap();
    match outcome(&failed) {
        Outcome::Failed(error) => assert_eq!(error.code(), ErrorCode::Database),
        other => panic!("{other:?}"),
    }
    match outcome(&panicked) {
        Outcome::Failed(error) => assert_eq!(error.code(), ErrorCode::Internal),
        other => panic!("{other:?}"),
    }
    let after = dispatcher
        .submit(0, || {}, |_: &Context<u32>| Ok(()))
        .unwrap();
    assert!(matches!(outcome(&after), Outcome::Completed));
}

#[test]
fn the_slot_is_free_as_soon_as_the_consumer_sees_the_end() {
    let dispatcher = dispatcher(1, 0, 1);
    for _ in 0..200 {
        let handle = dispatcher
            .submit(0, || {}, |_: &Context<u32>| Ok(()))
            .unwrap();
        assert!(matches!(outcome(&handle), Outcome::Completed));
    }
}

#[test]
fn refuses_limits_that_cannot_work() {
    for (workers, events) in [(0, 1), (1, 0)] {
        let limits = Limits {
            workers,
            queued: 1,
            events,
        };
        assert!(Dispatcher::new("test", limits).is_err());
    }
}
