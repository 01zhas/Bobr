//! The tab of sessions and locks, with a source which answers from memory.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_providers::pg::{Lock, ServerSession, Stop};
use bobr_ui::admin::{AdminView, Source};
use bobr_ui::connection;
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

#[derive(Default)]
struct Fake {
    sessions: Mutex<Vec<ServerSession>>,
    loads: Mutex<usize>,
    stopped: Mutex<Vec<(Stop, ServerSession)>>,
}

impl Source for Fake {
    fn explain(&self, target: &ServerSession) -> Result<Vec<String>, Error> {
        Ok(vec![format!("Result of {}", target.pid)])
    }

    fn load(&self) -> Result<(Vec<ServerSession>, Vec<Lock>), Error> {
        *self.loads.lock().unwrap() += 1;
        Ok((self.sessions.lock().unwrap().clone(), Vec::new()))
    }

    fn stop(&self, how: Stop, target: &ServerSession) -> Result<(), Error> {
        self.stopped.lock().unwrap().push((how, target.clone()));
        if target.user == "boss" {
            return Err(Error::new(ErrorCode::Database, "permission denied"));
        }
        Ok(())
    }
}

fn session(pid: &str, started: &str, user: &str) -> ServerSession {
    ServerSession {
        pid: pid.into(),
        started: started.into(),
        user: user.into(),
        ..ServerSession::default()
    }
}

fn open(
    cx: &mut TestAppContext,
    source: &Arc<Fake>,
    generation: Option<u64>,
) -> (AnyWindowHandle, Entity<AdminView>) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(1200.), px(600.)), |window, cx| {
        let admin = cx.new(|cx| AdminView::new(source.clone(), generation, window, cx));
        view = Some(admin.clone());
        gpui_kit::base::Root::new(admin, window, cx)
    });
    cx.run_until_parked();
    (window.into(), view.unwrap())
}

fn later(cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_session_is_stopped_only_as_it_was_shown_and_confirmed(cx: &mut TestAppContext) {
    let source = Arc::new(Fake::default());
    *source.sessions.lock().unwrap() = vec![session("1", "a", "ann"), session("2", "b", "boss")];
    let (window, view) = open(cx, &source, None);
    assert_eq!(view.read_with(cx, |view, _| view.sessions().len()), 2);
    view.update(cx, |view, cx| view.select(0, cx));
    // the question keeps the session it was asked about
    view.update(cx, |view, cx| view.ask(Stop::Terminate, cx));
    view.update(cx, |view, cx| view.abort(cx));
    assert!(source.stopped.lock().unwrap().is_empty());
    view.update(cx, |view, cx| view.ask(Stop::Cancel, cx));
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.confirm(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        *source.stopped.lock().unwrap(),
        [(Stop::Cancel, session("1", "a", "ann"))]
    );

    // the refusal of the server is shown
    view.update(cx, |view, cx| {
        view.select(1, cx);
        view.ask(Stop::Terminate, cx);
    });
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.confirm(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let message = view.read_with(cx, |view, _| view.message().map(str::to_owned));
    assert!(message.is_some_and(|text| text.contains("permission denied")));
}

#[gpui_kit::test]
fn the_selection_stays_with_its_session_and_is_not_passed_on(cx: &mut TestAppContext) {
    let source = Arc::new(Fake::default());
    *source.sessions.lock().unwrap() = vec![session("1", "a", "ann"), session("2", "b", "bob")];
    let (_, view) = open(cx, &source, None);
    view.update(cx, |view, cx| view.select(1, cx));
    let loads = *source.loads.lock().unwrap();
    source.sessions.lock().unwrap().remove(0);
    later(cx);
    assert!(*source.loads.lock().unwrap() > loads, "read again");
    let selected = view.read_with(cx, |view, _| view.selected().cloned());
    assert_eq!(selected, Some(session("2", "b", "bob")));

    // the same process number started anew is another session
    *source.sessions.lock().unwrap() = vec![session("2", "c", "bob")];
    later(cx);
    assert_eq!(view.read_with(cx, |view, _| view.selected().cloned()), None);
    view.update(cx, |view, cx| view.ask(Stop::Terminate, cx));
    assert!(view.read_with(cx, |view, _| view.asked().is_none()));
}

#[gpui_kit::test]
fn sessions_are_filtered_and_read_as_often_as_chosen(cx: &mut TestAppContext) {
    let source = Arc::new(Fake::default());
    let idle = ServerSession {
        state: "idle".into(),
        ..session("1", "a", "ann")
    };
    *source.sessions.lock().unwrap() = vec![idle, session("2", "b", "Bob")];
    let (window, view) = open(cx, &source, None);
    let shown = |cx: &mut TestAppContext| {
        view.read_with(cx, |view, _| {
            view.shown()
                .iter()
                .map(|found| found.pid.clone())
                .collect::<Vec<_>>()
        })
    };
    view.update(cx, |view, cx| view.toggle_idle(cx));
    assert_eq!(shown(cx), ["2"]);
    // the first row is now the second session
    view.update(cx, |view, cx| view.select(0, cx));
    assert_eq!(
        view.read_with(cx, |view, _| view.selected().map(|found| found.pid.clone())),
        Some("2".to_owned())
    );
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.explain(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.plan().to_vec()),
        ["Result of 2"]
    );
    view.update(cx, |view, cx| view.toggle_idle(cx));
    assert_eq!(shown(cx), ["1", "2"]);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.filter("ANN", window, cx));
    })
    .unwrap();
    assert_eq!(shown(cx), ["1"]);
    // a hidden session cannot be stopped by mistake
    assert_eq!(view.read_with(cx, |view, _| view.selected().cloned()), None);

    // 5 seconds, then 10, 30, 60 and by hand
    for _ in 0..4 {
        view.update(cx, |view, cx| view.next_interval(cx));
    }
    cx.run_until_parked();
    let loads = *source.loads.lock().unwrap();
    later(cx);
    later(cx);
    assert_eq!(*source.loads.lock().unwrap(), loads);
}

#[gpui_kit::test]
fn several_sessions_are_stopped_and_waits_make_a_tree(cx: &mut TestAppContext) {
    use bobr_ui::admin::Page;

    let source = Arc::new(Fake::default());
    let waiting = |pid: &str, by: &str| ServerSession {
        blocked_by: by.into(),
        ..session(pid, "a", "ann")
    };
    *source.sessions.lock().unwrap() = vec![
        waiting("3", "2"),
        waiting("2", "1"),
        session("1", "a", "boss"),
        session("4", "a", "bob"),
        // two which wait for each other
        waiting("5", "6"),
        waiting("6", "5"),
    ];
    let (window, view) = open(cx, &source, None);
    let tree = view.read_with(cx, |view, _| {
        view.waits()
            .iter()
            .map(|(depth, found)| (*depth, found.pid.clone()))
            .collect::<Vec<_>>()
    });
    let expected = [(0, "1"), (1, "2"), (2, "3"), (0, "5"), (1, "6"), (2, "5")];
    assert_eq!(tree, expected.map(|(depth, pid)| (depth, pid.to_owned())));

    view.update(cx, |view, cx| {
        view.mark(2, cx);
        view.select(3, cx);
        view.ask(Stop::Terminate, cx);
    });
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.confirm(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    let stopped: Vec<String> = source
        .stopped
        .lock()
        .unwrap()
        .iter()
        .map(|(_, found)| found.pid.clone())
        .collect();
    // the refusal of one does not keep the other
    assert_eq!(stopped, ["1", "4"]);
    let message = view.read_with(cx, |view, _| view.message().map(str::to_owned));
    assert!(message.is_some_and(|text| text.starts_with("1: ")));

    // nothing chosen on one page is carried to another
    view.update(cx, |view, cx| {
        view.mark(0, cx);
        view.show(Page::Locks, cx);
        view.ask(Stop::Terminate, cx);
    });
    assert!(view.read_with(cx, |view, _| view.asked().is_none()));
}

#[gpui_kit::test]
fn a_closed_tab_and_a_closed_connection_read_nothing(cx: &mut TestAppContext) {
    let source = Arc::new(Fake::default());
    *source.sessions.lock().unwrap() = vec![session("1", "a", "ann")];
    let (window, view) = open(cx, &source, Some(7));
    // the connection of the tab is not open any more
    cx.update(|cx| connection::global(cx).update(cx, |all, cx| all.set(None, cx)));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.sessions().is_empty() && !view.polls()));
    let loads = *source.loads.lock().unwrap();
    later(cx);
    assert_eq!(*source.loads.lock().unwrap(), loads);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
}

#[gpui_kit::test]
fn a_tab_which_is_no_longer_drawn_stops_reading(cx: &mut TestAppContext) {
    let source = Arc::new(Fake::default());
    let (window, view) = open(cx, &source, None);
    later(cx);
    assert!(view.read_with(cx, |view, _| view.polls()));
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    later(cx);
    later(cx);
    let loads = *source.loads.lock().unwrap();
    later(cx);
    assert_eq!(*source.loads.lock().unwrap(), loads);
    assert!(view.read_with(cx, |view, _| !view.polls()));
}

#[gpui_kit::test]
fn a_job_is_made_of_its_form_and_deleted_only_when_confirmed(cx: &mut TestAppContext) {
    use bobr_providers::pg::agent::{AgentJob, JobChange, NewJob, Schedule};
    use bobr_ui::admin::Page;

    #[derive(Default)]
    struct Agent(Mutex<Vec<JobChange>>);
    impl Source for Agent {
        fn load(&self) -> Result<(Vec<ServerSession>, Vec<Lock>), Error> {
            Ok((Vec::new(), Vec::new()))
        }
        fn stop(&self, _: Stop, _: &ServerSession) -> Result<(), Error> {
            Ok(())
        }
        fn jobs(&self) -> Result<Vec<AgentJob>, Error> {
            Ok(vec![AgentJob {
                id: 7,
                name: "nightly".into(),
                enabled: true,
                ..AgentJob::default()
            }])
        }
        fn change(&self, change: &JobChange) -> Result<(), Error> {
            self.0.lock().unwrap().push(change.clone());
            Ok(())
        }
    }

    cx.update(bobr_ui::init);
    let source = Arc::new(Agent::default());
    let mut view = None;
    let window = cx.open_window(size(px(1200.), px(600.)), |window, cx| {
        let admin = cx.new(|cx| AdminView::new(source.clone(), None, window, cx));
        view = Some(admin.clone());
        gpui_kit::base::Root::new(admin, window, cx)
    });
    let view = view.unwrap();
    view.update(cx, |view, cx| view.show(Page::Jobs, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.jobs().len()), 1);
    view.update(cx, |view, cx| {
        view.select_job(0, cx);
        view.ask_delete(cx);
    });
    assert!(source.0.lock().unwrap().is_empty());
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.confirm_delete(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_form(window, cx);
            for (at, text) in ["weekly", "sales", "select 1", "03:30"].iter().enumerate() {
                view.fill_form(at, text, window, cx);
            }
            view.create_job(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        *source.0.lock().unwrap(),
        [
            JobChange::Delete(7),
            JobChange::Create(NewJob {
                name: "weekly".into(),
                database: "sales".into(),
                sql: "select 1".into(),
                batch: false,
                when: Schedule::parse("03:30"),
            }),
        ]
    );
    // the form stays for a change which was refused, and closes after one which was made
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.select_job(0, cx);
            view.toggle_form(window, cx);
            view.fill_form(0, "more", window, cx);
            view.remove_from_job(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        source.0.lock().unwrap().last(),
        Some(&JobChange::Remove(7, "more".into()))
    );
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.fill_form(2, "select 2", window, cx);
            view.edit_in_job(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        source.0.lock().unwrap().last(),
        Some(JobChange::Edit(7, parts)) if parts.sql == "select 2"
    ));
    cx.update_window(window.into(), |_, window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_form(window, cx);
            view.next_property(cx);
            view.fill_form(4, "about it", window, cx);
            view.set_property(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        source.0.lock().unwrap().last(),
        Some(JobChange::Set(7, part, _, value)) if part.is_empty() && value == "about it"
    ));
}
