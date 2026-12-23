//! The tab of a backup or restore, with a runner which waits until it is let go.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use bobr_core::{Error, ErrorCode};
use bobr_providers::pg::dump::Job;
use bobr_ui::tasks::{DumpView, Kind, Runner};
use gpui_kit::prelude::*;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, px, size};

#[derive(Default)]
struct Fake {
    started: Mutex<Vec<Job>>,
    end: AtomicBool,
    canceled: AtomicBool,
}

impl Runner for Fake {
    fn run(
        &self,
        job: &Job,
        _: Option<&Path>,
        cancel: &AtomicBool,
        line: &mut dyn FnMut(&str),
    ) -> Result<(), Error> {
        self.started.lock().unwrap().push(job.clone());
        line("working");
        while !self.end.load(Ordering::Relaxed) {
            if cancel.load(Ordering::Relaxed) {
                self.canceled.store(true, Ordering::Relaxed);
                return Err(Error::new(ErrorCode::Database, "Canceled"));
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

fn open(
    cx: &mut TestAppContext,
    kind: Kind,
    runner: &Arc<Fake>,
) -> (AnyWindowHandle, Entity<DumpView>) {
    cx.update(bobr_ui::init);
    cx.executor().allow_parking();
    let mut view = None;
    let window = cx.open_window(size(px(900.), px(600.)), |window, cx| {
        let tool = cx.new(|cx| {
            DumpView::new(
                kind,
                "sales".into(),
                "db:5432".into(),
                runner.clone(),
                window,
                cx,
            )
        });
        view = Some(tool.clone());
        gpui_kit::base::Root::new(tool, window, cx)
    });
    cx.run_until_parked();
    (window.into(), view.unwrap())
}

fn act(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    view: &Entity<DumpView>,
    change: impl FnOnce(&mut DumpView, &mut gpui_kit::Window, &mut gpui_kit::Context<DumpView>),
) {
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| change(view, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
}

/// Waits for what the thread of the job does.
fn until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..1000 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("nothing happened");
}

#[gpui_kit::test]
fn a_restore_starts_only_when_confirmed_and_only_once(cx: &mut TestAppContext) {
    let runner = Arc::new(Fake::default());
    let (window, view) = open(cx, Kind::Restore, &runner);
    act(cx, window, &view, |view, window, cx| view.start(window, cx));
    assert!(
        view.read_with(cx, |view, _| view.message().is_some()),
        "no file"
    );
    act(cx, window, &view, |view, window, cx| {
        view.set_file("/tmp/sales.backup", window, cx);
        view.start(window, cx);
    });
    assert!(view.read_with(cx, |view, _| view.asked().is_some()));
    act(cx, window, &view, |view, _, cx| view.abort(cx));
    assert!(runner.started.lock().unwrap().is_empty());

    act(cx, window, &view, |view, window, cx| {
        view.start(window, cx);
        view.confirm(window, cx);
        // neither a second start nor a second confirmation begins another job
        view.start(window, cx);
        view.confirm(window, cx);
    });
    until(cx, |cx| {
        view.read_with(cx, |view, _| view.lines().any(|line| line == "working"))
    });
    assert_eq!(
        *runner.started.lock().unwrap(),
        [Job::Restore {
            database: "sales".into(),
            path: "/tmp/sales.backup".into(),
            clean: false,
        }]
    );
    runner.end.store(true, Ordering::Relaxed);
    until(cx, |cx| view.read_with(cx, |view, _| !view.running()));
}

#[gpui_kit::test]
fn a_backup_is_canceled(cx: &mut TestAppContext) {
    let runner = Arc::new(Fake::default());
    let (window, view) = open(cx, Kind::Backup, &runner);
    act(cx, window, &view, |view, window, cx| {
        view.set_file("/tmp/sales.backup", window, cx);
        view.start(window, cx);
    });
    assert!(view.read_with(cx, |view, _| view.running()));
    act(cx, window, &view, |view, _, _| view.cancel());
    until(cx, |cx| view.read_with(cx, |view, _| !view.running()));
    assert!(runner.canceled.load(Ordering::Relaxed));
    let message = view.read_with(cx, |view, _| view.message().map(str::to_owned));
    assert!(message.is_some_and(|text| text.contains("Canceled")));
}

#[gpui_kit::test]
fn the_whole_server_is_backed_up_with_pg_dumpall(cx: &mut TestAppContext) {
    let runner = Arc::new(Fake::default());
    runner.end.store(true, Ordering::Relaxed);
    let (window, view) = open(cx, Kind::Backup, &runner);
    act(cx, window, &view, |view, window, cx| {
        view.set_file("/tmp/all.sql", window, cx);
        view.set_all(true, true, cx);
        view.start(window, cx);
    });
    until(cx, |cx| view.read_with(cx, |view, _| !view.running()));
    assert_eq!(
        *runner.started.lock().unwrap(),
        [Job::BackupAll {
            database: "sales".into(),
            path: "/tmp/all.sql".into(),
            globals_only: true,
        }]
    );
}
