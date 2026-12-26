//! The viewers of one value: the cases of BOBR-107, without a window and with a headless one.

use bobr_data::{LobPreview, LobSource, Value};
use bobr_ui::viewers::hex::{HexEditor, needle};
use bobr_ui::viewers::markup::{MAX_DEPTH, format_json, format_xml, tree};
use bobr_ui::viewers::picture::{self, Refusal};
use bobr_ui::viewers::{Draft, Format, Mode, ValueViewer};
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

const PNG: &[u8] =
    include_bytes!("../../../../plugins/org.jkiss.dbeaver.ui/icons/dbeaver_logo_medium.png");

fn draft(bytes: &[u8], format: Format, binary: bool) -> Draft {
    Draft::new(Some(bytes.to_vec()), format, binary)
}

#[test]
fn null_empty_and_text_that_is_not_utf8() {
    let null = Draft::of(&Value::Null, Format::Plain).unwrap();
    let empty = Draft::of(&Value::Bytes(Vec::new()), Format::Plain).unwrap();
    assert!(null.is_null() && !empty.is_null());
    assert_eq!(null.change(), Ok(None));
    assert_eq!(empty.change(), Ok(None));
    assert!(Draft::of(&Value::Bool(true), Format::Plain).is_none());

    let broken = draft(b"a\xFF", Format::Plain, true);
    assert_eq!(broken.text(), None);
    assert_eq!(broken.change(), Ok(None));
    assert_eq!(broken.bytes(), b"a\xFF");
}

#[test]
fn a_change_is_given_only_when_valid() {
    let mut value = draft(br#"{"a":1}"#, Format::Json, false);
    value.set(br#"{"a":"#.to_vec());
    assert!(value.change().is_err());
    value.set(br#"{"a":2}"#.to_vec());
    assert_eq!(value.change(), Ok(Some(Value::Text(r#"{"a":2}"#.into()))));
    // back to the source is no change
    value.set(br#"{"a":1}"#.to_vec());
    assert_eq!(value.change(), Ok(None));
    value.set(b"x".to_vec());
    value.revert();
    assert_eq!(value.bytes(), br#"{"a":1}"#);
    assert!(!value.is_changed());
}

struct Source(Vec<u8>);

impl LobSource for Source {
    fn read(&mut self, _: u64, offset: u64, buffer: &mut [u8]) -> Result<usize, bobr_core::Error> {
        let rest = &self.0[(offset as usize).min(self.0.len())..];
        let count = rest.len().min(buffer.len()).min(1000);
        buffer[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }
}

#[test]
fn a_large_object_is_read_up_to_the_limit() {
    let lob = bobr_data::Lob {
        id: 1,
        length: None,
        preview: LobPreview::Bytes(Vec::new()),
    };
    let mut source = Source(vec![7; 5000]);
    let whole = Draft::load(&lob, &mut source, Format::Plain, 5000).unwrap();
    assert!(!whole.truncated && whole.bytes().len() == 5000);
    let mut cut = Draft::load(&lob, &mut source, Format::Plain, 4096).unwrap();
    assert!(cut.truncated && cut.bytes().len() == 4096);
    cut.set(vec![1]);
    assert_eq!(cut.change(), Ok(None));
}

#[test]
fn json_and_xml_are_indented_without_changing_tokens() {
    assert_eq!(
        format_json(r#"{"n":1.50e+400,"s":"a{,}\"  b","e":{},"l":[ ],"a":[1]}"#).unwrap(),
        "{\n  \"n\": 1.50e+400,\n  \"s\": \"a{,}\\\"  b\",\n  \"e\": {},\n  \"l\": [],\n  \"a\": [\n    1\n  ]\n}"
    );
    assert_eq!(
        format_xml("<?xml version=\"1.0\"?><a x=\"1\"><b>t &amp; u</b><c/><d></d></a>").unwrap(),
        "<?xml version=\"1.0\"?>\n<a x=\"1\">\n  <b>t &amp; u</b>\n  <c/>\n  <d></d>\n</a>"
    );
    assert!(format_xml("<a>text<b/></a>").is_err());
    for bad in ["<a>", "<a></b>", "<a/><b/>", "x<a/>", "<a x=1/>", ""] {
        assert!(Format::Xml.check(bad).is_err(), "{bad}");
    }
}

#[test]
fn deeply_nested_json() {
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(Format::Json.check(&deep).is_ok());
    assert!(format_json(&deep).is_err());
    let limit = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
    assert!(!tree(&format_json(&limit).unwrap(), 10_000).is_empty());
}

#[test]
fn hex_edits_select_and_undo() {
    let mut hex = HexEditor::new(vec![0x12, 0x34, 0x56]);
    hex.digit(0xA);
    hex.digit(0xB);
    assert_eq!(
        (hex.bytes.as_slice(), hex.cursor),
        (&[0xAB, 0x34, 0x56][..], 1)
    );
    hex.insert = true;
    hex.digit(0xC);
    hex.digit(0xD);
    assert_eq!(hex.bytes, [0xAB, 0xCD, 0x34, 0x56]);
    hex.go(0, false);
    hex.go(1, true);
    hex.delete();
    assert_eq!(hex.bytes, [0x34, 0x56]);
    hex.go(2, false);
    hex.digit(0xF);
    assert_eq!(hex.bytes, [0x34, 0x56, 0xF0]);
    while hex.undo() {}
    assert_eq!(hex.bytes, [0x12, 0x34, 0x56]);

    assert_eq!(needle("34 56"), [0x34, 0x56]);
    assert_eq!(needle("4V"), b"4V");
    assert!(hex.find(&[0x56]) && hex.cursor == 2);
    assert!(hex.find(&[0x12, 0x34]) && hex.selection() == (0..2));
    assert!(!hex.find(&[9]));
}

#[test]
fn images_are_checked_before_they_are_shown() {
    assert!(picture::check(PNG).is_ok());
    assert_eq!(picture::check(b"text"), Err(Refusal::NotAnImage));
    assert!(matches!(
        picture::check(&PNG[..PNG.len() / 2]),
        Err(Refusal::Damaged(_))
    ));
    // a header which promises 60000 x 60000 pixels
    let mut huge = b"BM".to_vec();
    huge.extend([0; 8]);
    huge.extend(54u32.to_le_bytes());
    huge.extend(40u32.to_le_bytes());
    huge.extend(60_000i32.to_le_bytes());
    huge.extend(60_000i32.to_le_bytes());
    huge.extend([1, 0, 24, 0]);
    huge.extend([0; 24]);
    assert!(picture::check(&huge).is_err());
}

#[gpui_kit::test]
fn tabs_without_edits_keep_the_bytes(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let text = "{\"a\":\r\n \"ё\"}\r\n";
    let mut view = None;
    let window = cx.open_window(size(px(700.), px(500.)), |window, cx| {
        let viewer =
            cx.new(|cx| ValueViewer::new(draft(text.as_bytes(), Format::Json, false), window, cx));
        view = Some(viewer.clone());
        gpui_kit::base::Root::new(viewer, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |viewer, cx| {
            for mode in [Mode::Hex, Mode::Tree, Mode::Image, Mode::Text] {
                viewer.set_mode(mode, window, cx);
            }
            viewer.set_formatted(true, window, cx);
            viewer.set_formatted(false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let viewer = view.read(cx);
        assert_eq!(viewer.draft.bytes(), text.as_bytes());
        assert_eq!(viewer.draft.change(), Ok(None));
    });

    // typed in the editor, the value changes; reverted, it is the source again
    cx.update_window(window, |_, window, cx| {
        let editor = view.read(cx).editor.clone();
        editor.update(cx, |editor, cx| {
            editor.focus(window, cx);
        });
    })
    .unwrap();
    cx.simulate_input(window, " ");
    cx.run_until_parked();
    cx.update(|cx| {
        let viewer = view.read(cx);
        assert!(viewer.draft.is_changed());
        // the line ends of the value are kept
        assert_eq!(
            viewer
                .draft
                .bytes()
                .windows(2)
                .filter(|w| w == b"\r\n")
                .count(),
            2
        );
    });
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |viewer, cx| viewer.revert(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).draft.bytes(), text.as_bytes()));

    // what a file holds replaces the value, and one which is too long does not
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |viewer, cx| {
            viewer.replace(b"from a file".to_vec(), window, cx);
            viewer.replace(vec![0; 16 << 20], window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).draft.bytes(), b"from a file"));
}

#[gpui_kit::test]
fn every_kind_of_value_opens_on_its_tab_and_hex_keys_edit(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(700.), px(500.)), |window, cx| {
        let viewer =
            cx.new(|cx| ValueViewer::new(Draft::new(None, Format::Plain, false), window, cx));
        view = Some(viewer.clone());
        gpui_kit::base::Root::new(viewer, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    for (value, mode) in [
        (draft(PNG, Format::Plain, true), Mode::Image),
        (draft(&PNG[..100], Format::Plain, true), Mode::Hex),
        (draft(b"", Format::Plain, true), Mode::Text),
        (draft(&[0xFF, 0x00], Format::Plain, true), Mode::Hex),
    ] {
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |viewer, cx| viewer.show(value, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(view.read(cx).mode, mode));
    }
    // click-less focus: the keys go to the grid of bytes
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |viewer, cx| viewer.focus_bytes(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(window, "a b");
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).draft.bytes(), [0xAB, 0x00]));
    cx.simulate_keystrokes(window, "secondary-z secondary-z");
    cx.run_until_parked();
    cx.update(|cx| assert!(!view.read(cx).draft.is_changed()));
}

#[gpui_kit::test]
fn a_value_is_formatted_searched_by_offset_and_turned(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut view = None;
    let window = cx.open_window(size(px(700.), px(500.)), |window, cx| {
        let text = b"{\"a\":1}";
        let viewer = cx.new(|cx| ValueViewer::new(draft(text, Format::Json, false), window, cx));
        view = Some(viewer.clone());
        gpui_kit::base::Root::new(viewer, window, cx)
    });
    let window = window.into();
    let view = view.unwrap();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |viewer, cx| {
            viewer.set_mode(Mode::Hex, window, cx);
            viewer.go_to("0x3", cx);
            assert_eq!(viewer.hex.cursor, 3);
            viewer.go_to("99", cx);
            assert_eq!(viewer.hex.cursor, 3);
            assert!(!viewer.message.is_empty());

            viewer.set_mode(Mode::Text, window, cx);
            viewer.format_value(window, cx);
            assert!(viewer.draft.is_changed());
            assert!(viewer.draft.text().is_some_and(|t| t.contains('\n')));

            viewer.show(draft(PNG, Format::Plain, true), window, cx);
            viewer.rotate(cx);
            assert_eq!(viewer.turns, 1);
            assert_eq!(viewer.draft.bytes(), PNG);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let value = draft(PNG, Format::Plain, true);
    let path = bobr_ui::viewers::temporary_file(&value).unwrap();
    assert_eq!(path.extension().unwrap(), "png");
    assert_eq!(std::fs::read(&path).unwrap(), PNG);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
