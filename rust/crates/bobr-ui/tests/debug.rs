//! The debugger tab, with a source which answers from memory.

// No glob import of `gpui_kit`: `gpui_kit::test` would replace the `#[test]` of its own macro
use std::sync::{Arc, Mutex};

use bobr_core::{Error, ErrorCode};
use bobr_providers::pg::debug::{Frame, State, Step, Stopped};
use bobr_ui::debug::{DebugView, Source};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<String>>,
}

fn stopped(line: u32) -> State {
    State::Stopped(Stopped {
        source: vec!["begin".into(), "  return 1;".into(), "end".into()],
        stack: vec![Frame {
            function: 42,
            name: "f".into(),
            line,
            arguments: String::new(),
        }],
        variables: Vec::new(),
    })
}

impl Source for Fake {
    fn start(&self, call: &str) -> Result<State, Error> {
        self.asked.lock().unwrap().push(call.to_owned());
        Ok(stopped(1))
    }

    fn attach(&self, pid: Option<u32>) -> Result<State, Error> {
        self.asked.lock().unwrap().push(format!("attach {pid:?}"));
        Ok(stopped(1))
    }

    fn interrupt(&self) {}

    fn step(&self, step: Step) -> Result<State, Error> {
        self.asked.lock().unwrap().push(format!("{step:?}"));
        Ok(match step {
            Step::Continue => State::Finished("1".into()),
            _ => stopped(2),
        })
    }

    fn breakpoint(&self, function: u32, line: u32, set: bool) -> Result<(), Error> {
        if line == 3 {
            return Err(Error::new(ErrorCode::Database, "no code on this line"));
        }
        self.asked
            .lock()
            .unwrap()
            .push(format!("break {function} {line} {set}"));
        Ok(())
    }

    fn stop(&self) -> Result<(), Error> {
        Ok(())
    }
}

#[gpui_kit::test]
fn steps_and_breakpoints_until_the_function_returns(cx: &mut TestAppContext) {
    let source = Arc::new(Fake::default());
    cx.update(bobr_ui::init);
    let mut view = None;
    cx.open_window(size(px(1200.), px(600.)), |window, cx| {
        let debug = cx.new(|cx| DebugView::new(source.clone(), "select f()".into(), window, cx));
        view = Some(debug.clone());
        gpui_kit::base::Root::new(debug, window, cx)
    });
    let view = view.unwrap();
    // nothing runs yet
    view.update(cx, |view, cx| view.step(Step::Over, cx));
    view.update(cx, |view, cx| view.start(cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| view.toggle(2, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.breakpoints().contains(&(42, 2))));
    // a refused breakpoint is not shown as set
    view.update(cx, |view, cx| view.toggle(3, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.breakpoints().len()), 1);
    assert!(view.read_with(cx, |view, _| view.message().is_some()));
    view.update(cx, |view, cx| view.step(Step::Over, cx));
    cx.run_until_parked();
    let line = view.read_with(cx, |view, _| view.stopped().map(|s| s.stack[0].line));
    assert_eq!(line, Some(2));
    view.update(cx, |view, cx| view.step(Step::Continue, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.stopped().is_none()));
    assert!(view.read_with(cx, |view, _| view.breakpoints().is_empty()));
    assert!(view.read_with(cx, |view, _| {
        view.message().is_some_and(|m| m.ends_with(" 1"))
    }));
    // the call of another session, whose result goes to that session
    view.update(cx, |view, cx| view.attach(cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.stopped().is_some()));
    view.update(cx, |view, cx| view.stop(cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.stopped().is_none()));
    assert_eq!(
        *source.asked.lock().unwrap(),
        [
            "select f()",
            "break 42 2 true",
            "Over",
            "Continue",
            "attach None"
        ]
    );
}
