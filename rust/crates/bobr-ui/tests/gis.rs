//! Geometries as PostGIS 3 writes them: the hex of its `geometry` and the text of `ST_AsEWKT`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bobr_data::{Opaque, Table, Value};
use bobr_ui::gis::panel::{Choice, SpatialPanel, transform_query};
use bobr_ui::gis::shape::{Kind, Primitive, from_wkt, hits, parse};
use bobr_ui::gis::tiles::{degrees, mercator, visible};
use bobr_ui::grid::Grid;
use bobr_ui::results::ResultsView;
use bobr_ui::results::panels::Area;
use gpui_kit::prelude::*;
use gpui_kit::{TestAppContext, px, size};

#[test]
fn hex_of_postgis() {
    // SELECT 'SRID=4326;POINT(76.9 43.25)'::geometry
    let point = parse("0101000020E61000009A999999993953400000000000A04540").unwrap();
    assert_eq!(point.kind, Kind::Point);
    assert_eq!(point.srid, Some(4326));
    assert_eq!(point.ewkt(), "SRID=4326;POINT (76.9 43.25)");
    // POINT Z (1 2 3), and POINT EMPTY
    let z = parse("0101000080000000000000F03F00000000000000400000000000000840").unwrap();
    assert_eq!((z.wkt().as_str(), z.srid), ("POINT Z (1 2 3)", None));
    let empty = parse("0101000000000000000000F87F000000000000F87F").unwrap();
    assert!(empty.is_empty() && empty.bounds().is_none());
    assert_eq!(empty.wkt(), "POINT EMPTY");
    // big endian ISO WKB of LINESTRING M (0 0 1, 2 0 2)
    let line = parse(concat!(
        "00000007D200000002",
        "000000000000000000000000000000003FF0000000000000",
        "400000000000000000000000000000004000000000000000",
    ))
    .unwrap();
    assert_eq!(line.wkt(), "LINESTRING M (0 0 1, 2 0 2)");
}

#[test]
fn text_and_back() {
    for text in [
        "LINESTRING (0 0, 1 1.5, 2 0)",
        "POLYGON ((0 0, 9 0, 9 9, 0 0), (1 1, 2 1, 2 2, 1 1))",
        "MULTIPOINT ((1 2), (3 4))",
        "MULTIPOLYGON (((0 0, 1 0, 1 1, 0 0)), ((2 2, 3 2, 3 3, 2 2)))",
        "GEOMETRYCOLLECTION (POINT (1 2), LINESTRING (0 0, 1 1), POINT EMPTY)",
        "CURVEPOLYGON (CIRCULARSTRING (0 0, 2 0, 0 0), (1 0, 1.2 0, 1 0.2, 1 0))",
        "COMPOUNDCURVE ((0 0, 1 0), CIRCULARSTRING (1 0, 2 1, 3 0))",
        "TIN Z (((0 0 0, 0 0 1, 0 1 0, 0 0 0)))",
        "POLYGON EMPTY",
    ] {
        assert_eq!(from_wkt(text).unwrap().wkt(), text);
    }
    // the short forms of PostGIS
    assert_eq!(
        parse("SRID=4326;MULTIPOINT(1 2, 3 4)").unwrap().ewkt(),
        "SRID=4326;MULTIPOINT ((1 2), (3 4))"
    );
    assert_eq!(parse("pointz(1 2 3)").unwrap().wkt(), "POINT Z (1 2 3)");
}

#[test]
fn broken_values_say_why() {
    for text in [
        "",
        "red",
        "POINT",
        "POINT(1)",
        "POINT(1 2) x",
        "LINESTRING(0 0,",
        "0101000000",
        "010100000000000000000000000000000000000000ff",
        "0103000000FFFFFFFF",
        "01AA000000",
        "010Я",
    ] {
        assert!(parse(text).is_err(), "{text:?}");
    }
}

#[test]
fn holes_arcs_and_export() {
    let polygon = from_wkt("POLYGON((0 0,9 0,9 9,0 9,0 0),(3 3,6 3,6 6,3 6,3 3))").unwrap();
    let area = &polygon.primitives()[0];
    assert!(hits(area, [1., 1.], 0.1));
    assert!(!hits(area, [4.5, 4.5], 0.1), "the hole");
    assert!(!hits(area, [20., 1.], 0.1));
    assert_eq!(polygon.bounds(), Some(([0., 0.], [9., 9.])));

    // half a circle of radius 1 about (1, 0), over the top
    let arc = from_wkt("CIRCULARSTRING(0 0, 1 1, 2 0)").unwrap();
    let Primitive::Line(line) = &arc.primitives()[0] else {
        panic!("a line");
    };
    assert!(
        line.iter()
            .all(|p| ((p[0] - 1.).hypot(p[1]) - 1.).abs() < 1e-9)
    );
    let (low, high) = arc.bounds().unwrap();
    assert!(low[1] > -1e-9 && (high[1] - 1.).abs() < 1e-9);

    let many = from_wkt("MULTILINESTRING((0 0,1 1),(2 2,3 3))").unwrap();
    assert_eq!(
        many.geo_json().to_string(),
        r#"{"type":"MultiLineString","coordinates":[[[0.0,0.0],[1.0,1.0]],[[2.0,2.0],[3.0,3.0]]]}"#
    );
}

#[gpui_kit::test]
fn the_panel_draws_a_column_of_geometries(cx: &mut TestAppContext) {
    cx.update(bobr_ui::init);
    let mut made = None;
    let window = cx.open_window(size(px(600.), px(500.)), |window, cx| {
        let results = cx.new(|cx| ResultsView::new(window, cx));
        let panel = cx.new(|cx| SpatialPanel::new(results.clone(), window, cx));
        made = Some((results, panel.clone()));
        gpui_kit::base::Root::new(panel, window, cx)
    });
    let (results, panel) = made.unwrap();
    let text = |t: &str| Value::Text(t.to_owned());
    let rows = [
        text("POLYGON((0 0,10 0,10 10,0 10,0 0))"),
        text("POINT(20 5)"),
        Value::Null,
        text("POINT EMPTY"),
        text("red"),
    ];
    let mut table = Table::new(2, usize::MAX);
    let rows = rows.into_iter().enumerate();
    let rows = rows.map(|(n, geometry)| vec![Value::Int(n as i64), geometry]);
    assert!(table.append(rows.collect()).is_ok());
    let grid = Grid::new(table, vec!["id".to_owned(), "geom".to_owned()]);
    let draw = |cx: &mut TestAppContext| {
        for _ in 0..2 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
        }
    };
    cx.update_window(window.into(), |_, window, cx| {
        results.update(cx, |view, cx| {
            view.show(grid, Duration::ZERO, false, window, cx);
            view.set_source("select".into(), vec!["int4".into(), "geometry".into()], cx);
        });
    })
    .unwrap();
    draw(cx);
    cx.update(|cx| {
        let layer = panel.read(cx).layer().expect("read");
        assert_eq!(layer.features.len(), 2);
        assert_eq!((layer.nulls, layer.empty), (1, 1));
        assert_eq!(layer.broken[0].0, 5);
        assert!(
            layer
                .geo_json(&["id".into(), "geom".into()])
                .contains("\"row\":2")
        );
    });
    // the middle of the drawing is between the two, its left part inside the square
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.zoom(1., cx);
            panel.choose_at((150., 150.), cx);
        })
    });
    draw(cx);
    cx.update(|cx| {
        assert_eq!(panel.read(cx).chosen().map(|f| f.row), Some(1));
        let layer = panel.read(cx).layer().unwrap();
        // no SRID, so there is nothing to transform from
        assert_eq!(transform_query(&layer.features, None, 4326), None);
        let sql = transform_query(&layer.features, Some(3857), 4326).unwrap();
        assert!(sql.contains("(1, 'SRID=3857;POINT (20 5)')"), "{sql}");
    });

    // the cells show what they hold as text
    cx.update(|cx| {
        let grid = results.read(cx).grid().unwrap().clone();
        let hex = text("0101000020E61000009A999999993953400000000000A04540");
        let grid = &grid.read(cx).state.read(cx).delegate().grid;
        assert_eq!(
            grid.readable(1, hex.clone()),
            text("SRID=4326;POINT (76.9 43.25)")
        );
        assert_eq!(grid.readable(0, hex.clone()), hex);
        // PostgreSQL sends a geometry as a value of its own type
        let opaque = Value::Opaque(Opaque {
            provider: "postgresql".to_owned(),
            type_name: "geometry".to_owned(),
            text: hex.text(),
        });
        assert_eq!(
            grid.readable(1, opaque),
            text("SRID=4326;POINT (76.9 43.25)")
        );
    });

    // a map is read only once it is turned on, and takes what it can place
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    cx.update(|cx| {
        panel.update(cx, |panel, _| {
            panel.set_fetch(Arc::new(move |url| {
                seen.lock().unwrap().push(url.to_owned());
                Err("offline".to_owned())
            }));
        })
    });
    draw(cx);
    assert!(asked.lock().unwrap().is_empty());
    cx.update(|cx| {
        cx.default_global::<Area>().spatial = Choice {
            tiles: Some("http://tiles/{z}/{x}/{y}".to_owned()),
            labels: Some("id".to_owned()),
            ..Choice::default()
        };
    });
    cx.update(|cx| panel.update(cx, |_, cx| cx.notify()));
    draw(cx);
    cx.update(|cx| assert_eq!(panel.read(cx).layer().unwrap().unplaced, 2));
    cx.update(|cx| cx.default_global::<Area>().spatial.srid = Some(4326));
    cx.update(|cx| panel.update(cx, |_, cx| cx.notify()));
    draw(cx);
    cx.update(|cx| {
        assert_eq!(panel.read(cx).layer().unwrap().unplaced, 0);
        let svg = panel.read(cx).svg();
        assert!(
            svg.contains("fill-rule") && svg.contains(">0</text>"),
            "{svg}"
        );
        let area = Area::get(cx);
        assert_eq!(Area::from_json(&area.to_json()), area);
    });
    let asked = asked.lock().unwrap();
    assert!(!asked.is_empty() && asked.iter().all(|url| url.starts_with("http://tiles/")));
    let file = std::env::temp_dir().join(format!("bobr-gis-{}.png", std::process::id()));
    cx.update(|cx| panel.read(cx).save(&file)).unwrap();
    assert!(std::fs::metadata(&file).unwrap().len() > 0);
    _ = std::fs::remove_file(file);
}

#[test]
fn projection_and_tiles() {
    let almaty = [76.9, 43.25];
    let metres = mercator(almaty);
    assert!((metres[0] - 8_560_489.).abs() < 1000., "{metres:?}");
    let back = degrees(metres);
    assert!((back[0] - almaty[0]).abs() < 1e-9 && (back[1] - almaty[1]).abs() < 1e-9);
    // the whole world in 512 pixels is four tiles of the first zoom
    let tiles = visible([0., 0.], 512. / 40_075_016.68, (512., 512.));
    assert_eq!(tiles.len(), 4);
    assert_eq!(tiles[0].url("{z}/{x}/{y}"), "1/0/0");
    assert!((tiles[0].left).abs() < 0.1 && (tiles[0].side - 256.).abs() < 0.1);
}
