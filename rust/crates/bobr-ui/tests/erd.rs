/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! ER diagrams: what is read from the catalog rows, where cards stand and what is kept.

use bobr_ui::erd::doc::{Attributes, History, Logical, Look, Member, Notation, Note, Saved, Style};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bobr_ui::erd::export::{erd, graphml, pdf, raster, read_erd, svg};
use bobr_ui::erd::model::{Diagram, Scope, Source, query, read};
use bobr_ui::erd::view::{DiagramPanel, DraggedTable, Load, Sources, Target};
use gpui_kit::TestAppContext;
use gpui_kit::prelude::*;

fn column(table: &str, name: &str, key: bool, place: &str) -> Vec<String> {
    let text = |v: bool| v.to_string();
    [
        "c",
        "s",
        table,
        name,
        "integer",
        &text(key),
        &text(key),
        "",
        "",
        "table",
        place,
    ]
    .map(str::to_owned)
    .to_vec()
}

fn key(table: &str, name: &str, from: &str, to: &str, far: &str, place: &str) -> Vec<String> {
    [
        "f",
        "s",
        table,
        name,
        from,
        "s",
        to,
        far,
        "false false",
        "a",
        place,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Two tables which refer to each other, a composite key and a self reference.
fn rows() -> Vec<Vec<String>> {
    vec![
        column("a", "id", true, "1"),
        column("a", "b_id", false, "2"),
        column("b", "id", true, "1"),
        column("b", "line", true, "2"),
        column("b", "a_id", false, "3"),
        column("b", "parent", false, "4"),
        column("lonely", "", false, ""),
        key("a", "a_b", "b_id", "b", "id", "1"),
        key("b", "b_a", "a_id", "a", "id", "1"),
        key("b", "b_parent", "parent", "b", "id", "1"),
        key("b", "b_parent", "line", "b", "line", "2"),
    ]
}

fn place(diagram: &Diagram, name: &str) -> (f32, f32) {
    let table = diagram.tables.iter().find(|t| t.name == name).expect(name);
    (table.x, table.y)
}

#[test]
fn cycles_composite_keys_and_self_references_are_read_and_laid_out() {
    let mut diagram = read("s", &rows());
    assert_eq!(diagram.tables.len(), 3);
    assert!(diagram.tables[2].columns.is_empty());
    assert_eq!(diagram.relations.len(), 3);
    let parent = &diagram.relations[2];
    assert_eq!(parent.from_columns, ["parent", "line"]);
    assert_eq!(parent.to_columns, ["id", "line"]);
    assert_eq!(parent.ends(), ("N", "1"));

    diagram.restore(&Saved::default(), None);
    for (i, a) in diagram.tables.iter().enumerate() {
        for b in &diagram.tables[i + 1..] {
            let ((aw, ah), (bw, bh)) = (a.size(), b.size());
            let apart = a.x + aw <= b.x || b.x + bw <= a.x || a.y + ah <= b.y || b.y + bh <= a.y;
            assert!(apart, "{} covers {}", a.name, b.name);
        }
    }
    assert!(diagram.relations.iter().all(|r| diagram.route(r).is_some()));
    let svg = svg(&diagram, &[]);
    assert_eq!(svg.matches("<polyline").count(), 3);
    assert_eq!(svg.matches("font-weight=\"bold\"").count(), 3 + 3);
}

#[test]
fn saved_places_are_kept_and_a_vanished_table_is_marked() {
    let mut diagram = read("s", &rows());
    diagram.restore(&Saved::default(), None);
    diagram.tables[0].x = 1000.;
    diagram.tables[0].y = 7.;
    diagram.tables[1].hidden = true;
    let mut saved = Saved::default();
    saved.place(&diagram);

    // "a" is gone and "c" is new
    let mut changed: Vec<_> = rows().into_iter().filter(|r| r[2] != "a").collect();
    changed.insert(0, column("c", "id", true, "1"));
    let mut again = read("s", &changed);
    again.restore(&saved, None);
    assert_eq!(place(&again, "b"), place(&diagram, "b"));
    assert_eq!(place(&again, "a"), (1000., 7.));
    let a = again.tables.iter().find(|t| t.name == "a").expect("a");
    assert!(a.missing && a.columns.is_empty());
    assert!(again.tables.iter().any(|t| t.name == "b" && t.hidden));
    // the new one stands right of everything saved
    assert!(place(&again, "c").0 > 1000.);
    // the hidden card takes its lines with it
    assert!(again.relations.iter().all(|r| again.route(r).is_none()));

    // a diagram of a selection neither shows nor forgets the others
    let asked = vec!["lonely".to_owned()];
    let only: Vec<_> = rows().into_iter().filter(|r| r[2] == "lonely").collect();
    let mut selection = read("s", &only);
    selection.restore(&saved, Some(&asked));
    assert_eq!(selection.tables.len(), 1);
    let mut kept = saved.clone();
    kept.place(&selection);
    assert_eq!(kept.positions, saved.positions);
}

#[test]
fn names_are_quoted_in_the_query() {
    let tables = vec!["o'k".to_owned()];
    let sql = query(Scope::Schema("s'; drop table x; --", Some(&tables)));
    assert!(sql.contains("E's''; drop table x; --'"), "{sql}");
    assert!(sql.contains("c.relname IN (E'o''k')"), "{sql}");
}

#[test]
fn a_relation_and_a_key_of_the_diagram_show_on_the_cards() {
    let mut diagram = read("s", &rows());
    let mut saved = Saved::default();
    saved.keys.insert("lonely".to_owned(), vec![]);
    saved.relate(Logical {
        name: String::new(),
        from: "a".to_owned(),
        from_columns: vec!["id".to_owned()],
        to: "b".to_owned(),
        to_columns: vec!["a_id".to_owned()],
    });
    saved.style.attributes = Attributes::Keys;
    saved.visibility.insert("b".to_owned(), Attributes::None);
    diagram.restore(&saved, None);
    assert_eq!(diagram.relations.len(), 4);
    assert!(diagram.relations[3].logical && diagram.dashed(&diagram.relations[3]));
    assert_eq!(diagram.relations[3].name, "logical_1");
    let shown = |name: &str| diagram.table(name).map(|t| t.rows.len());
    assert_eq!((shown("a"), shown("b")), (Some(2), Some(0)));
    // restoring again adds nothing twice
    diagram.restore(&saved, None);
    assert_eq!(diagram.relations.len(), 4);
}

#[test]
fn notations_draw_signs_and_bends_shape_a_line() {
    let mut diagram = read("s", &rows());
    let mut saved = Saved::default();
    diagram.restore(&saved, None);
    saved.place(&diagram);
    let relation = diagram.relations[0].clone();
    let line = diagram.route(&relation).expect("shown");
    assert!(diagram.marks(&relation, &line).is_empty());
    saved.style.notation = Notation::CrowsFoot;
    saved.bends.insert(relation.id(), vec![(500., 500.)]);
    diagram.restore(&saved, None);
    let line = diagram.route(&relation).expect("shown");
    assert_eq!((line.len(), line[1]), (3, (500., 500.)));
    assert_eq!(diagram.marks(&relation, &line).len(), 4);
    saved.style.notation = Notation::Idef1x;
    diagram.restore(&saved, None);
    assert!(!diagram.marks(&relation, &line).is_empty());
}

#[test]
fn changes_are_taken_back_and_done_again() {
    let mut history = History::default();
    let first = Saved::default();
    let mut second = first.clone();
    second.hidden.insert("a".to_owned());
    history.push(first.clone());
    assert_eq!(history.undo(&second), Some(first.clone()));
    assert_eq!(history.redo(&first), Some(second.clone()));
    assert_eq!(history.redo(&second), None);
}

#[test]
fn an_erd_file_keeps_tables_notes_and_relations() {
    let mut diagram = read("", &rows());
    let mut saved = Saved {
        name: Some("mine <1>".to_owned()),
        ..Saved::default()
    };
    saved.notes.push(Note {
        text: "a < b & c".to_owned(),
        x: 1.,
        y: 2.,
        width: 100.,
        height: 50.,
        ..Note::default()
    });
    saved.colors.insert("s.a".to_owned(), "#0a0b0c".to_owned());
    saved.relate(Logical {
        name: "mine".to_owned(),
        from: "s.a".to_owned(),
        from_columns: vec!["id".to_owned()],
        to: "s.b".to_owned(),
        to_columns: vec!["a_id".to_owned()],
    });
    diagram.restore(&saved, None);
    saved.place(&diagram);
    let text = erd(&diagram, &saved, "mine <1>", "c1");
    let back = read_erd(&text).expect("our own file");
    assert_eq!(back.name.as_deref(), Some("mine <1>"));
    assert_eq!(back.members.len(), 3);
    assert_eq!(back.notes, saved.notes);
    assert_eq!(back.colors, saved.colors);
    assert_eq!(back.relations, saved.relations);
    for (name, &(x, y)) in &back.positions {
        let table = diagram.table(name).expect(name);
        assert_eq!((table.x as i32, table.y as i32), (x as i32, y as i32));
    }
    assert!(graphml(&diagram).contains("<edge "));
    assert!(read_erd("<other/>").is_err());
}

#[test]
fn a_picture_is_written_in_the_format_of_its_name() {
    let mut diagram = read("s", &rows());
    diagram.restore(&Saved::default(), None);
    let folder = std::env::temp_dir().join(format!("bobr-erd-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("a folder");
    for (name, start) in [
        ("a.png", &b"\x89PNG"[..]),
        ("a.gif", b"GIF8"),
        ("a.bmp", b"BM"),
    ] {
        let file = folder.join(name);
        raster(&svg(&diagram, &[]), &file).expect("drawn");
        assert!(std::fs::read(&file).expect("written").starts_with(start));
    }
    _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_diagram_of_ones_own_asks_for_its_tables_only() {
    let members = [("s".to_owned(), "a".to_owned())];
    let sql = query(Scope::Tables(&members));
    assert!(sql.contains("IN ((E's', E'a'))"), "{sql}");
    assert!(query(Scope::Tables(&[])).contains("AND false"));
}

#[test]
fn a_line_goes_around_a_card_in_its_way() {
    let mut diagram = read("s", &rows());
    let mut saved = Saved::default();
    for (name, x, y) in [("a", 0., 0.), ("b", 800., 0.), ("lonely", 300., 0.)] {
        saved.positions.insert(name.to_owned(), (x, y));
    }
    diagram.restore(&saved, None);
    let card = diagram.table("lonely").expect("lonely");
    let (w, h) = card.size();
    let line = diagram.route(&diagram.relations[0]).expect("shown");
    for part in line.windows(2) {
        let (left, right) = (part[0].0.min(part[1].0), part[0].0.max(part[1].0));
        let (top, bottom) = (part[0].1.min(part[1].1), part[0].1.max(part[1].1));
        assert!(
            !(left < card.x + w && right > card.x && top < card.y + h && bottom > card.y),
            "{line:?}"
        );
    }
    // a bigger card is bigger in the model, so lines and pictures follow
    saved.looks.insert(
        "a".to_owned(),
        Look {
            size: 200,
            ..Look::default()
        },
    );
    diagram.restore(&saved, None);
    let small = card_width(&read("s", &rows()), "a");
    assert_eq!(card_width(&diagram, "a"), 2. * small);
}

fn card_width(diagram: &Diagram, name: &str) -> f32 {
    diagram.table(name).expect(name).size().0
}

#[test]
fn tables_of_another_connection_join_a_diagram() {
    let member = Member {
        connection: "c2".to_owned(),
        database: Some("other".to_owned()),
        schema: "s".to_owned(),
        table: "a".to_owned(),
    };
    let mut diagram = read("", &rows());
    let source = Source {
        connection: "c2".to_owned(),
        database: Some("other".to_owned()),
        label: "second".to_owned(),
    };
    diagram.merge(read("", &rows()), source);
    let mut saved = Saved {
        others: vec![member.clone()],
        ..Saved::default()
    };
    diagram.restore(&saved, None);
    saved.place(&diagram);
    let table = diagram.table(&member.name()).expect("the other one");
    assert_eq!(table.title, "second: s.a");
    // its keys stay between its own tables
    let inside = |r: &bobr_ui::erd::model::Relation| {
        r.from.starts_with("c2/other/") == r.to.starts_with("c2/other/")
    };
    assert!(diagram.relations.iter().all(inside));
    assert_eq!(diagram.relations.len(), 6);

    let text = erd(&diagram, &saved, "both", "c1");
    let back = read_erd(&text).expect("our own file");
    assert_eq!(back.members.len(), 3);
    assert!(back.others.contains(&member), "{:?}", back.others);
    assert_eq!(back.others.len(), 3);
    assert!(back.positions.contains_key(&member.name()));

    saved.remove(&member.name());
    assert!(saved.others.is_empty());
}

#[test]
fn a_diagram_is_printed_on_pages() {
    let diagram = read("", &rows());
    let picture = svg(&diagram, &[]);
    let file = std::env::temp_dir().join(format!("bobr-erd-{}.pdf", std::process::id()));
    let pages = |style: &Style, picture: &str| {
        pdf(picture, style, &file).unwrap();
        let written = std::fs::read(&file).unwrap();
        assert!(written.starts_with(b"%PDF-1.4") && written.ends_with(b"%%EOF\n"));
        String::from_utf8_lossy(&written)
            .matches("/Type /Page ")
            .count()
    };
    let mut style = Style::default();
    let large = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2000\" height=\"1000\"/>";
    assert_eq!(pages(&style, &picture), 1);
    assert_eq!(pages(&style, large), 1, "shrunk onto one page");
    style.split = true;
    // 1500 by 750 points over pages of 538 by 785
    assert_eq!(pages(&style, large), 3);
    style.landscape = true;
    assert_eq!(pages(&style, large), 4);
    _ = std::fs::remove_file(file);
}

#[gpui_kit::test]
fn a_table_of_another_connection_is_dropped_on_an_own_diagram(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let file = std::env::temp_dir().join(format!("bobr-erd-own-{}.json", std::process::id()));
    Saved {
        name: Some("both".to_owned()),
        ..Saved::default()
    }
    .store(&file)
    .unwrap();
    let target = Target {
        title: "both".to_owned(),
        connection: "c1".to_owned(),
        database: None,
        schema: String::new(),
        tables: None,
        file: file.clone(),
    };
    let load: Load = Arc::new(|_| Ok(Vec::new()));
    let panel = cx.update(|cx| cx.new(|cx| DiagramPanel::new(target, load, cx)));
    let open = Arc::new(AtomicBool::new(true));
    let still = open.clone();
    let sources: Sources = Arc::new(move |id, _, _| {
        let load: Load = Arc::new(|_| Ok(rows()));
        (still.load(Ordering::SeqCst) && id == "c2").then(|| ("second".to_owned(), load))
    });
    let dragged = DraggedTable {
        connection: "c2".to_owned(),
        database: None,
        schema: "s".to_owned(),
        table: "a".to_owned(),
    };
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.set_sources(sources, cx);
            panel.drop_table(&dragged, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let panel = panel.read(cx);
        assert_eq!(panel.state().others.len(), 1);
        let table = panel.diagram().table("c2//s.a").expect("read elsewhere");
        assert_eq!(table.title, "second: s.a");
        assert!(!table.missing);
    });
    // the other connection is closed: its card stays, marked as missing
    open.store(false, Ordering::SeqCst);
    cx.update(|cx| panel.update(cx, |panel, cx| panel.refresh(cx)));
    cx.run_until_parked();
    cx.update(|cx| {
        let panel = panel.read(cx);
        assert!(panel.diagram().table("c2//s.a").expect("kept").missing);
        assert!(panel.message().is_some());
    });
    _ = std::fs::remove_file(file);
}
