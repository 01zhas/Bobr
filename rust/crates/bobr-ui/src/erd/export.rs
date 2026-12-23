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

//! The diagram as files: pictures (SVG, PNG, GIF, BMP), GraphML and the `.erd` files of
//! DBeaver, which can also be read.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use super::doc::{Logical, Member, Note, Saved, Style};
use super::model::{Diagram, HEADER, ROW, Relation, Table, key};

/// The colour of a line by the `ON DELETE` rule of its key.
pub fn delete_colour(rule: char) -> u32 {
    match rule {
        'c' => 0xd1_43_43,
        'n' => 0x2e_86_c1,
        'd' => 0x8e_44_ad,
        'r' => 0xd6_89_10,
        _ => 0x7f_8c_8d,
    }
}

/// The colour of the title of the cards of a schema.
pub fn schema_colour(schema: &str) -> u32 {
    const COLOURS: [u32; 7] = [
        0xd6_ea_f8, 0xd5_f5_e3, 0xfc_f3_cf, 0xfa_db_d8, 0xe8_da_ef, 0xd1_f2_eb, 0xfd_eb_d0,
    ];
    let sum: usize = schema.bytes().map(usize::from).sum();
    COLOURS[sum % COLOURS.len()]
}

/// The colour of the title of a card: by its connection when the diagram holds several, else
/// by its schema when that is not the diagram's.
pub fn header_colour(diagram: &Diagram, table: &Table) -> Option<u32> {
    if !diagram.style.colour_schemas {
        return None;
    }
    match &table.source {
        Some(source) => Some(schema_colour(&source.label)),
        None => (!table.schema.is_empty() && table.schema != diagram.schema)
            .then(|| schema_colour(&table.schema)),
    }
}

/// `#rrggbb` as a number.
pub fn parse_colour(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    u32::from_str_radix(hex, 16).ok()
}

fn escape(value: &str) -> String {
    value
        .chars()
        // XML has no place for most control characters
        .filter(|&c| c >= ' ' || matches!(c, '\n' | '\t' | '\r'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The shown cards, notes and relations as a picture.
pub fn svg(diagram: &Diagram, notes: &[Note]) -> String {
    let (mut right, mut bottom) = diagram.extent();
    let mut left = diagram.cards().map(|(_, t)| t.x).fold(0., f32::min);
    let mut top = diagram.cards().map(|(_, t)| t.y).fold(0., f32::min);
    for note in notes {
        left = f32::min(left, note.x);
        top = f32::min(top, note.y);
        right = f32::max(right, note.x + note.width);
        bottom = f32::max(bottom, note.y + note.height);
    }
    let (left, top) = (left - 20., top - 20.);
    let (width, height) = (right - left + 40., bottom - top + 40.);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"{left} {top} {width} {height}\" font-family=\"sans-serif\" \
         font-size=\"12\">\n<rect x=\"{left}\" y=\"{top}\" width=\"{width}\" \
         height=\"{height}\" fill=\"white\"/>\n"
    );
    for note in notes.iter().filter(|n| n.back) {
        draw_note(&mut svg, note);
    }
    for relation in &diagram.relations {
        draw_relation(&mut svg, diagram, relation);
    }
    for (_, table) in diagram.cards() {
        draw_card(&mut svg, diagram, table);
    }
    for note in notes.iter().filter(|n| !n.back) {
        draw_note(&mut svg, note);
    }
    svg.push_str("</svg>\n");
    svg
}

fn draw_note(svg: &mut String, note: &Note) {
    let fill = note.color.as_deref().filter(|c| parse_colour(c).is_some());
    let _ = writeln!(
        svg,
        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\" stroke=\"gray\"/>",
        note.x,
        note.y,
        note.width,
        note.height,
        fill.unwrap_or("#fff9c4")
    );
    for (i, line) in note.text.lines().enumerate() {
        let y = note.y + 16. + 16. * i as f32;
        let _ = writeln!(
            svg,
            "<text x=\"{}\" y=\"{y}\">{}</text>",
            note.x + 6.,
            escape(line)
        );
    }
}

fn polyline(svg: &mut String, line: &[(f32, f32)], stroke: &str, more: &str) {
    let points: Vec<String> = line.iter().map(|(x, y)| format!("{x},{y}")).collect();
    let _ = writeln!(
        svg,
        "<polyline points=\"{}\" fill=\"none\" stroke=\"{stroke}\"{more}/>",
        points.join(" ")
    );
}

fn draw_relation(svg: &mut String, diagram: &Diagram, relation: &Relation) {
    let Some(line) = diagram.route(relation) else {
        return;
    };
    let stroke = match diagram.style.colour_deletes && !relation.logical {
        true => format!("#{:06x}", delete_colour(relation.on_delete)),
        false => "#808080".to_owned(),
    };
    let dash = match diagram.dashed(relation) {
        true => " stroke-dasharray=\"5 3\"",
        false => "",
    };
    let title = format!("<!-- {} -->", escape(&relation.name).replace("--", "- -"));
    let _ = writeln!(svg, "{title}");
    polyline(svg, &line, &stroke, &format!("{dash} class=\"relation\""));
    for mark in diagram.marks(relation, &line) {
        polyline(svg, &mark, &stroke, "");
    }
    if diagram.style.notation == super::doc::Notation::Numbers {
        let (from, to) = relation.ends();
        let n = line.len();
        for (label, end, next) in [(from, line[0], line[1]), (to, line[n - 1], line[n - 2])] {
            let x = if next.0 >= end.0 {
                end.0 + 4.
            } else {
                end.0 - 18.
            };
            let _ = writeln!(svg, "<text x=\"{x}\" y=\"{}\">{label}</text>", end.1 - 3.);
        }
    }
}

fn draw_card(svg: &mut String, diagram: &Diagram, table: &Table) {
    let (w, h) = table.size();
    let (x, y) = (table.x, table.y);
    let dash = if table.missing {
        " stroke-dasharray=\"4\""
    } else {
        ""
    };
    let fill = table.color.as_deref().filter(|c| parse_colour(c).is_some());
    let head = header_colour(diagram, table)
        .map_or_else(|| "none".to_owned(), |colour| format!("#{colour:06x}"));
    if let Some(font) = &table.look.font {
        let _ = writeln!(svg, "<g font-family=\"{}\">", escape(font));
    }
    let _ = writeln!(
        svg,
        "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"{}\" stroke=\"black\" \
         stroke-width=\"{}\"{dash}/>\n\
         <rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{HEADER}\" fill=\"{head}\"/>\n\
         <text x=\"{}\" y=\"{}\" font-weight=\"bold\">{}</text>\n\
         <line x1=\"{x}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"black\"/>",
        fill.unwrap_or(match table.look.transparent {
            true => "none",
            false => "white",
        }),
        table.look.border.max(1),
        x + 8.,
        y + 17.,
        escape(&table.title),
        y + HEADER,
        x + w,
        y + HEADER
    );
    for (i, (&column, (name, right))) in table.shown.iter().zip(&table.rows).enumerate() {
        let base = y + HEADER + ROW * i as f32 + 14.;
        let weight = if table.columns[column].key {
            "bold"
        } else {
            "normal"
        };
        let _ = writeln!(
            svg,
            "<text x=\"{}\" y=\"{base}\" font-weight=\"{weight}\">{}</text>\n\
             <text x=\"{}\" y=\"{base}\" text-anchor=\"end\" fill=\"gray\">{}</text>",
            x + 8.,
            escape(name),
            x + w - 8.,
            escape(right)
        );
    }
    if table.look.font.is_some() {
        svg.push_str("</g>\n");
    }
}

/// The most pages of a diagram printed at its size.
const PAGES: u32 = 100;

/// Writes the diagram as a PDF of pictures of the pages of `style`, to print it from.
pub fn pdf(svg: &str, style: &Style, file: &Path) -> Result<(), String> {
    let mut options = resvg::usvg::Options::default();
    options.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_str(svg, &options).map_err(|error| error.to_string())?;
    // the paper and what is inside its margins, in points
    let (mut width, mut height) = match style.letter {
        true => (612., 792.),
        false => (595., 842.),
    };
    if style.landscape {
        std::mem::swap(&mut width, &mut height);
    }
    let margin = f32::from(style.margin.min(40)) * 72. / 25.4;
    let (inner, tall) = (width - 2. * margin, height - 2. * margin);
    // a unit of the diagram is a pixel of a screen, three quarters of a point
    let (across, down) = (tree.size().width() * 0.75, tree.size().height() * 0.75);
    let fit = match style.split {
        true => 1.,
        false => (inner / across).min(tall / down).min(1.),
    };
    let columns = (across * fit / inner - 0.001).ceil().max(1.) as u32;
    let rows = (down * fit / tall - 0.001).ceil().max(1.) as u32;
    if columns.saturating_mul(rows) > PAGES {
        return Err(format!("more than {PAGES} pages"));
    }
    // 150 dots in an inch
    let dots = 150. / 72.;
    let (w, h) = ((inner * dots) as u32, (tall * dots) as u32);
    let mut pages = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let mut pixels = resvg::tiny_skia::Pixmap::new(w, h).ok_or("the page has no size")?;
            pixels.fill(resvg::tiny_skia::Color::WHITE);
            let scale = 0.75 * fit * dots;
            let transform = resvg::tiny_skia::Transform::from_scale(scale, scale)
                .post_translate(-((column * w) as f32), -((row * h) as f32));
            resvg::render(&tree, transform, &mut pixels.as_mut());
            let image =
                image::RgbaImage::from_raw(w, h, pixels.take()).ok_or("the page has no size")?;
            let image = image::DynamicImage::ImageRgba8(image).into_rgb8();
            let mut picture = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut picture, 92)
                .encode_image(&image)
                .map_err(|error| error.to_string())?;
            pages.push(picture);
        }
    }

    // the objects 1 and 2 are the catalog and the list of pages, then three for each page
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 3 + 3 * i))
        .collect();
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>",
            pages.len(),
            kids.join(" ")
        )
        .into_bytes(),
    ];
    for (i, picture) in pages.into_iter().enumerate() {
        let page = 3 + 3 * i;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] \
                 /Resources << /XObject << /I {} 0 R >> >> /Contents {} 0 R >>",
                page + 2,
                page + 1
            )
            .into_bytes(),
        );
        let place = format!("q {inner} 0 0 {tall} {margin} {margin} cm /I Do Q");
        objects.push(
            format!("<< /Length {} >>\nstream\n{place}\nendstream", place.len()).into_bytes(),
        );
        let mut image = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB \
             /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            picture.len()
        )
        .into_bytes();
        image.extend(picture);
        image.extend(b"\nendstream");
        objects.push(image);
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).into_bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let table = out.len();
    let count = objects.len() + 1;
    out.extend(format!("xref\n0 {count}\n0000000000 65535 f \n").into_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").into_bytes());
    }
    out.extend(
        format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n")
            .into_bytes(),
    );
    std::fs::write(file, out).map_err(|error| error.to_string())
}

/// The most pixels of a side of a picture; larger diagrams are scaled down.
const SIDE: f32 = 8000.;

/// Draws the SVG into the file, in the format of its extension: `png`, `gif` or `bmp`.
pub fn raster(svg: &str, file: &Path) -> Result<(), String> {
    let mut options = resvg::usvg::Options::default();
    options.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_str(svg, &options).map_err(|error| error.to_string())?;
    let size = tree.size();
    let scale = (SIDE / size.width().max(size.height())).min(1.);
    let width = (size.width() * scale).ceil() as u32;
    let height = (size.height() * scale).ceil() as u32;
    let mut pixels =
        resvg::tiny_skia::Pixmap::new(width, height).ok_or("the picture has no size")?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixels.as_mut());
    // the background is opaque, so premultiplied and plain pixels are the same
    let image = image::RgbaImage::from_raw(width, height, pixels.take())
        .ok_or("the picture has no size")?;
    image.save(file).map_err(|error| error.to_string())
}

/// The shown cards and relations as GraphML, with their places for yEd and alike.
pub fn graphml(diagram: &Diagram) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <graphml xmlns=\"http://graphml.graphdrawing.org/xmlns\">\n\
         <key id=\"name\" for=\"all\" attr.name=\"name\" attr.type=\"string\"/>\n\
         <key id=\"columns\" for=\"node\" attr.name=\"columns\" attr.type=\"string\"/>\n\
         <key id=\"x\" for=\"node\" attr.name=\"x\" attr.type=\"float\"/>\n\
         <key id=\"y\" for=\"node\" attr.name=\"y\" attr.type=\"float\"/>\n\
         <graph edgedefault=\"directed\">\n",
    );
    let ids: BTreeMap<&str, usize> = (diagram.cards())
        .map(|(i, t)| (t.name.as_str(), i))
        .collect();
    for (i, table) in diagram.cards() {
        let columns: Vec<String> = (table.rows.iter())
            .map(|(name, right)| format!("{name} {right}"))
            .collect();
        let _ = writeln!(
            out,
            "<node id=\"n{i}\"><data key=\"name\">{}</data><data key=\"columns\">{}</data>\
             <data key=\"x\">{}</data><data key=\"y\">{}</data></node>",
            escape(&table.title),
            escape(&columns.join("\n")),
            table.x,
            table.y
        );
    }
    for relation in &diagram.relations {
        let ends = (
            ids.get(relation.from.as_str()),
            ids.get(relation.to.as_str()),
        );
        if let (Some(from), Some(to)) = ends {
            let _ = writeln!(
                out,
                "<edge source=\"n{from}\" target=\"n{to}\"><data key=\"name\">{}</data></edge>",
                escape(&relation.name)
            );
        }
    }
    out.push_str("</graph>\n</graphml>\n");
    out
}

/// The diagram as a `.erd` file of DBeaver; `connection` is the id of its data source.
pub fn erd(diagram: &Diagram, saved: &Saved, name: &str, connection: &str) -> String {
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<diagram version=\"1\" name=\"{}\">\n\
         <entities>\n",
        escape(name)
    );
    // the diagram's own tables first, then those of each other connection and database
    let mut sources: BTreeMap<(&str, &str), Vec<(usize, &Table)>> = BTreeMap::new();
    let mut own = Vec::new();
    for (i, table) in diagram.cards().filter(|(_, t)| !t.missing) {
        match &table.source {
            Some(s) => sources
                .entry((&s.connection, s.database.as_deref().unwrap_or_default()))
                .or_default()
                .push((i, table)),
            None => own.push((i, table)),
        }
    }
    let mut ids = BTreeMap::new();
    let blocks = std::iter::once(((connection, ""), own)).chain(sources);
    for ((connection, database), tables) in blocks {
        let database = match database {
            "" => String::new(),
            name => format!(" database=\"{}\"", escape(name)),
        };
        let _ = writeln!(out, "<data-source id=\"{}\"{database}>", escape(connection));
        for (i, table) in tables {
            ids.insert(table.name.as_str(), i + 1);
            let colour = table.color.as_deref().and_then(parse_colour).map(|c| {
                let [_, r, g, b] = c.to_be_bytes();
                format!(" color-bg=\"{r},{g},{b}\"")
            });
            let _ = writeln!(
                out,
                "<entity id=\"{}\" name=\"{}\" fq-name=\"{}\"{} x=\"{}\" y=\"{}\">\n\
                 <path name=\"{}\"/>\n</entity>",
                i + 1,
                escape(&table.table),
                escape(&format!("{}.{}", table.schema, table.table)),
                colour.unwrap_or_default(),
                table.x as i32,
                table.y as i32,
                escape(&table.schema)
            );
        }
        out.push_str("</data-source>\n");
    }
    out.push_str("</entities>\n");
    if !saved.notes.is_empty() {
        out.push_str("<notes>\n");
        for note in &saved.notes {
            let _ = writeln!(
                out,
                "<note x=\"{}\" y=\"{}\" w=\"{}\" h=\"{}\">{}</note>",
                note.x as i32,
                note.y as i32,
                note.width as i32,
                note.height as i32,
                escape(&note.text)
            );
        }
        out.push_str("</notes>\n");
    }
    out.push_str("<relations>\n");
    for relation in &diagram.relations {
        let (Some(from), Some(to)) = (
            ids.get(relation.from.as_str()),
            ids.get(relation.to.as_str()),
        ) else {
            continue;
        };
        let kind = if relation.logical {
            "virtual_fk"
        } else {
            "foreignkey"
        };
        let _ = writeln!(
            out,
            "<relation name=\"{}\" type=\"{kind}\" pk-ref=\"{to}\" fk-ref=\"{from}\">",
            escape(&relation.name)
        );
        if relation.logical {
            for (column, far) in relation.from_columns.iter().zip(&relation.to_columns) {
                let _ = writeln!(
                    out,
                    "<column name=\"{}\" ref-name=\"{}\"/>",
                    escape(column),
                    escape(far)
                );
            }
        }
        for (x, y) in saved.bends.get(&relation.id()).into_iter().flatten() {
            let _ = writeln!(
                out,
                "<bend type=\"abs\" x=\"{}\" y=\"{}\"/>",
                *x as i32, *y as i32
            );
        }
        out.push_str("</relation>\n");
    }
    out.push_str("</relations>\n</diagram>\n");
    out
}

/// A `.erd` file of DBeaver as a diagram of the user's own.
pub fn read_erd(text: &str) -> Result<Saved, String> {
    // DBeaver can write a document type in front, which holds no entities of its own
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let document = roxmltree::Document::parse_with_options(text, options)
        .map_err(|error| error.to_string())?;
    let root = document.root_element();
    if !root.has_tag_name("diagram") {
        return Err("not a diagram file".to_owned());
    }
    let mut saved = Saved {
        name: Some(root.attribute("name").unwrap_or_default().to_owned()),
        ..Saved::default()
    };
    let number = |node: roxmltree::Node, attribute: &str| -> Option<f32> {
        node.attribute(attribute)?.parse().ok()
    };
    let colour = |node: roxmltree::Node| {
        let parts: Vec<u8> = (node.attribute("color-bg")?.split(','))
            .filter_map(|p| p.trim().parse().ok())
            .collect();
        match parts.as_slice() {
            [r, g, b] => Some(format!("#{r:02x}{g:02x}{b:02x}")),
            _ => None,
        }
    };
    let mut names = BTreeMap::new();
    for node in document.descendants() {
        match node.tag_name().name() {
            "entity" => {
                let Some(table) = node.attribute("name") else {
                    continue;
                };
                let schema = node
                    .children()
                    .find(|c| c.has_tag_name("path"))
                    .and_then(|c| c.attribute("name"))
                    .unwrap_or("public");
                // tables of the first data source are the diagram's own
                let source = node.parent_element().filter(|s| {
                    s.has_tag_name("data-source") && s.prev_sibling_element().is_some()
                });
                let name = match source {
                    Some(source) => {
                        let member = Member {
                            connection: source.attribute("id").unwrap_or_default().to_owned(),
                            database: source.attribute("database").map(str::to_owned),
                            schema: schema.to_owned(),
                            table: table.to_owned(),
                        };
                        let name = member.name();
                        saved.others.push(member);
                        name
                    }
                    None => {
                        saved.members.push((schema.to_owned(), table.to_owned()));
                        key("", schema, table)
                    }
                };
                if let (Some(x), Some(y)) = (number(node, "x"), number(node, "y")) {
                    saved.positions.insert(name.clone(), (x, y));
                }
                if let Some(colour) = colour(node) {
                    saved.colors.insert(name.clone(), colour);
                }
                if let Some(id) = node.attribute("id") {
                    names.insert(id.to_owned(), name);
                }
            }
            "note" => saved.notes.push(Note {
                text: node.text().unwrap_or_default().to_owned(),
                x: number(node, "x").unwrap_or_default(),
                y: number(node, "y").unwrap_or_default(),
                width: number(node, "w").unwrap_or(160.),
                height: number(node, "h").unwrap_or(60.),
                color: colour(node),
                back: false,
            }),
            "relation" => {
                let end = |attribute| node.attribute(attribute).and_then(|id| names.get(id));
                let (Some(from), Some(to)) = (end("fk-ref"), end("pk-ref")) else {
                    continue;
                };
                let relation_name = node.attribute("name").unwrap_or_default();
                let columns: Vec<_> = (node.children())
                    .filter(|c| c.has_tag_name("column"))
                    .filter_map(|c| Some((c.attribute("name")?, c.attribute("ref-name")?)))
                    .collect();
                // only the relations of the diagram list their columns
                if !columns.is_empty() {
                    saved.relate(Logical {
                        name: relation_name.to_owned(),
                        from: from.clone(),
                        from_columns: columns.iter().map(|c| c.0.to_owned()).collect(),
                        to: to.clone(),
                        to_columns: columns.iter().map(|c| c.1.to_owned()).collect(),
                    });
                }
                let bends: Vec<(f32, f32)> = (node.children())
                    .filter(|c| c.has_tag_name("bend") && c.attribute("type") == Some("abs"))
                    .filter_map(|c| Some((number(c, "x")?, number(c, "y")?)))
                    .collect();
                if !bends.is_empty() {
                    saved.bends.insert(format!("{from}/{relation_name}"), bends);
                }
            }
            _ => {}
        }
    }
    Ok(saved)
}
