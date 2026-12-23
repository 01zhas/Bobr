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

use bobr_ui::erd::model::{Diagram, Saved, query, read};

fn column(table: &str, name: &str, key: bool, place: &str) -> Vec<String> {
    let text = |v: bool| v.to_string();
    [
        "c",
        table,
        name,
        "integer",
        &text(key),
        &text(key),
        "",
        "",
        place,
    ]
    .map(str::to_owned)
    .to_vec()
}

fn key(table: &str, name: &str, from: &str, to: &str, far: &str, place: &str) -> Vec<String> {
    ["f", table, name, from, to, far, "false", "false", place]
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
    let svg = diagram.svg();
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
    let saved = diagram.keep(Saved::default());

    // "a" is gone and "c" is new
    let mut changed: Vec<_> = rows().into_iter().filter(|r| r[1] != "a").collect();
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
    let only: Vec<_> = rows().into_iter().filter(|r| r[1] == "lonely").collect();
    let mut selection = read("s", &only);
    selection.restore(&saved, Some(&asked));
    assert_eq!(selection.tables.len(), 1);
    assert_eq!(selection.keep(saved.clone()).positions, saved.positions);
}

#[test]
fn names_are_quoted_in_the_query() {
    let tables = vec!["o'k".to_owned()];
    let sql = query("s'; drop table x; --", Some(&tables));
    assert!(sql.contains("E's''; drop table x; --'"), "{sql}");
    assert!(sql.contains("c.relname IN (E'o''k')"), "{sql}");
}
