//! Compares objects of the navigator by their properties and writes the report as XHTML, as
//! DBeaver's `cmp.simple` does.
//!
//! The caller loads the trees; nothing here talks to a database. The report matches the one of
//! `CompareObjectsExecutor` and `CompareReportRenderer` byte for byte.

const SCRIPT_PROPERTIES: [&str; 2] = ["objectDefinitionText", "extendedDefinitionText"];

/// One property of an object, as the object editor would read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Property {
    pub id: String,
    /// The name shown to the user.
    pub title: String,
    /// Read from the database only when asked for.
    pub lazy: bool,
    pub hidden: bool,
    /// The text of the value; a referenced object gives its name.
    pub value: Option<String>,
}

/// An object of the navigator with everything below it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// Children of the compared objects are matched by this name.
    pub display_name: String,
    /// The path from the top of the navigator; shown in the head of the report.
    pub full_name: String,
    /// The type shown to the user, such as `Table`.
    pub kind: String,
    /// A folder has no properties of its own.
    pub folder: bool,
    /// Not an object of the database.
    pub is_virtual: bool,
    pub system: bool,
    pub properties: Vec<Property>,
    pub children: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub skip_system: bool,
    pub lazy_properties: bool,
    pub only_structure: bool,
    /// Compare the DDL also when the other lazy properties are not compared.
    pub scripts: bool,
    pub only_differences: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            skip_system: true,
            lazy_properties: false,
            only_structure: false,
            scripts: false,
            only_differences: false,
        }
    }
}

#[derive(Debug)]
pub struct Row<'a> {
    pub title: &'a str,
    /// One per compared object.
    pub values: Vec<Option<&'a str>>,
}

/// One compared object, or one folder of them.
#[derive(Debug)]
pub struct Line<'a> {
    /// One per compared object; `None` where it has no such child.
    pub nodes: Vec<Option<&'a Node>>,
    pub properties: Vec<Row<'a>>,
    /// The compared objects themselves have depth 1.
    pub depth: usize,
    pub differs: bool,
}

impl<'a> Line<'a> {
    /// The node which names the line.
    fn first(&self) -> Option<&'a Node> {
        self.nodes.iter().flatten().next().copied()
    }
}

#[derive(Debug)]
pub struct Report<'a> {
    pub roots: &'a [Node],
    /// The objects in depth-first order.
    pub lines: Vec<Line<'a>>,
}

/// Compares `roots`, two or more objects, with everything below them.
pub fn compare<'a>(roots: &'a [Node], options: &Options) -> Report<'a> {
    let mut lines = Vec::new();
    walk(roots.iter().map(Some).collect(), 1, options, &mut lines);
    Report { roots, lines }
}

fn walk<'a>(
    nodes: Vec<Option<&'a Node>>,
    depth: usize,
    options: &Options,
    lines: &mut Vec<Line<'a>>,
) {
    let present: Vec<&Node> = nodes.iter().flatten().copied().collect();
    let mut line = Line {
        differs: present.len() < nodes.len(),
        properties: Vec::new(),
        nodes,
        depth,
    };
    // One object alone is not compared with anything, and nothing below it is read
    if present.len() < 2 {
        lines.push(line);
        return;
    }
    if !present[0].folder {
        line.properties = rows(present[0], &line.nodes, options);
        line.differs |= line
            .properties
            .iter()
            .any(|row| row.values.iter().any(|value| *value != row.values[0]));
    }
    let nodes = line.nodes.clone();
    lines.push(line);

    let mut names: Vec<&str> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for child in present.iter().flat_map(|node| &node.children) {
        if child.is_virtual || (options.skip_system && child.system) {
            continue;
        }
        if seen.insert(child.display_name.as_str()) {
            names.push(&child.display_name);
        }
    }
    // shortcut: a linear search per name, as in Java; index the names if a schema with tens of
    // thousands of tables is too slow to compare
    for name in names {
        let children = nodes
            .iter()
            .map(|node| node.and_then(|n| n.children.iter().find(|c| c.display_name == name)))
            .collect();
        walk(children, depth + 1, options, lines);
    }
}

/// The properties of the first object decide which rows there are.
fn rows<'a>(first: &'a Node, nodes: &[Option<&'a Node>], options: &Options) -> Vec<Row<'a>> {
    let has_lazy = first.properties.iter().any(|p| p.lazy);
    let scripts = has_lazy && options.scripts;
    let lazy = has_lazy && options.lazy_properties;
    if options.only_structure && !scripts {
        return Vec::new();
    }
    first
        .properties
        .iter()
        .map(|property| {
            let script = SCRIPT_PROPERTIES.contains(&property.id.as_str());
            let load = if property.lazy {
                lazy || (scripts && script)
            } else {
                !property.hidden
            } && (script || !options.only_structure);
            let value = |node: &'a Node| {
                let property = node.properties.iter().find(|p| p.id == property.id)?;
                property.value.as_deref()
            };
            Row {
                title: &property.title,
                values: nodes
                    .iter()
                    .map(|node| node.filter(|_| load).and_then(value))
                    .collect(),
            }
        })
        .collect()
}

/// The part of DBeaver's `XMLBuilder` which the report needs, with its line breaks.
struct Xml {
    out: String,
    open: Vec<&'static str>,
    /// A start tag which still takes attributes.
    in_tag: bool,
    /// Text was the last thing written, so the end tag follows it directly.
    after_text: bool,
}

impl Xml {
    fn start(&mut self, name: &'static str) {
        if self.in_tag {
            self.out.push('>');
        }
        if !self.after_text {
            self.out.push('\n');
        }
        self.indent(self.open.len());
        self.out.push('<');
        self.out.push_str(name);
        self.open.push(name);
        self.in_tag = true;
        self.after_text = false;
    }

    fn indent(&mut self, level: usize) {
        self.out.extend(std::iter::repeat_n('\t', level));
    }

    fn attribute(&mut self, name: &str, value: &str) {
        self.out.push(' ');
        self.out.push_str(name);
        self.out.push_str("=\"");
        self.escape(value);
        self.out.push('"');
    }

    fn text(&mut self, text: &str) {
        self.raw("");
        self.escape(text);
    }

    fn raw(&mut self, text: &str) {
        if self.in_tag {
            self.out.push('>');
        }
        self.out.push_str(text);
        self.in_tag = false;
        self.after_text = true;
    }

    fn end(&mut self) {
        let Some(name) = self.open.pop() else { return };
        if self.in_tag {
            self.out.push_str("/>");
        } else {
            if !self.after_text {
                self.out.push('\n');
                self.indent(self.open.len());
            }
            self.out.push_str("</");
            self.out.push_str(name);
            self.out.push('>');
        }
        self.in_tag = false;
        self.after_text = false;
    }

    /// One element with text only.
    fn element(&mut self, name: &'static str, text: &str) {
        self.start(name);
        self.text(text);
        self.end();
    }

    fn escape(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '&' => self.out.push_str("&amp;"),
                '"' => self.out.push_str("&quot;"),
                '\'' => self.out.push_str("&#39;"),
                '<' => self.out.push_str("&lt;"),
                '>' => self.out.push_str("&gt;"),
                c => self.out.push(c),
            }
        }
    }
}

impl Report<'_> {
    /// The report as an XHTML page. With `only_differences`, equal objects and properties are
    /// left out, and the objects above a difference stay.
    pub fn html(&self, only_differences: bool) -> String {
        let mut xml = Xml {
            out: concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
                "<!DOCTYPE html \n",
                "     PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\"\n",
                "    \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">"
            )
            .to_owned(),
            open: Vec::new(),
            in_tag: false,
            after_text: false,
        };
        xml.start("html");
        xml.start("head");
        xml.start("meta");
        xml.attribute("http-equiv", "Content-Type");
        xml.attribute("content", "text/html; charset=utf-8");
        xml.end();
        xml.element("title", "Compare report");
        xml.end();
        xml.start("body");
        self.style(&mut xml);
        xml.start("table");
        xml.attribute("width", "100%");
        xml.attribute("cellspacing", "0");
        xml.attribute("cellpadding", "0");
        self.body(&mut xml, only_differences);
        xml.end();
        xml.end();
        xml.end();
        xml.out
    }

    fn style(&self, xml: &mut Xml) {
        let mut styles = concat!(
            "table {font-family:\"Lucida Sans Unicode\", \"Lucida Grande\", Sans-Serif;",
            "font-size:12px;text-align:left;} ",
            ".missing {color:red;} .differs {color:blue;}",
            ".object td,th {border-top:solid 1px; border-right:solid 1px; border-color: black; ",
            "white-space:nowrap;} ",
            ".property td,th {border-top:dashed 1px; border-right:solid 1px; ",
            "border-color: black; white-space:pre; } ",
            ".struct {border-top:none; !important } ",
            "td,th {word-break: break-word; max-width: 0; white-space: normal !important;}",
            "td:hover { background-color: #f2f2f2;}"
        )
        .to_owned();
        let deepest = self.lines.iter().map(|line| line.depth).max().unwrap_or(0);
        for level in 1..=deepest + 1 {
            styles.push_str(&format!(
                ".level{level} td,th {{ text-align:left; padding-left:{}px; }} ",
                20 * level
            ));
        }
        xml.start("style");
        xml.raw(&styles);
        xml.end();
    }

    fn body(&self, xml: &mut Xml, only_differences: bool) {
        let mut differs: Vec<bool> = self.lines.iter().map(|line| line.differs).collect();
        if only_differences {
            // The objects above a difference are shown too
            for i in 0..self.lines.len() {
                if !differs[i] {
                    continue;
                }
                let mut depth = self.lines[i].depth;
                for k in (0..i).rev() {
                    if self.lines[k].depth < depth {
                        if differs[k] {
                            break;
                        }
                        depth = self.lines[k].depth;
                        differs[k] = true;
                    }
                }
            }
        }

        xml.start("tr");
        xml.element("th", "Structure");
        for root in self.roots {
            xml.element("th", &root.full_name);
        }
        xml.end();

        for (i, line) in self.lines.iter().enumerate() {
            let Some(first) = line.first() else { continue };
            if only_differences && !differs[i] {
                continue;
            }
            let folder = first.folder && !differs[i];
            // An equal folder with nothing in it says nothing
            let empty = self
                .lines
                .get(i + 1)
                .is_none_or(|next| next.depth <= line.depth);
            if folder && empty {
                continue;
            }

            xml.start("tr");
            xml.attribute("class", &format!("object level{}", line.depth));
            xml.attribute("valign", "top");
            xml.element("td", &first.kind);
            if folder {
                xml.start("td");
                xml.attribute("colspan", &line.nodes.len().to_string());
                xml.raw("&nbsp;");
                xml.end();
            } else {
                for node in &line.nodes {
                    xml.start("td");
                    match node {
                        Some(node) => xml.text(&node.name),
                        None => {
                            xml.attribute("class", "missing");
                            xml.text("N/A");
                        }
                    }
                    xml.end();
                }
            }
            xml.end();

            for row in &line.properties {
                property(xml, line, row, only_differences);
            }
        }

        xml.start("tr");
        xml.attribute("class", "object");
        xml.start("td");
        xml.attribute("colspan", &(self.roots.len() + 1).to_string());
        xml.text(&format!("{} objects compared", self.lines.len()));
        xml.end();
        xml.end();
    }
}

fn property(xml: &mut Xml, line: &Line, row: &Row, only_differences: bool) {
    let mut differs = false;
    let mut first = None;
    for (node, value) in line.nodes.iter().zip(&row.values) {
        if node.is_none() {
            continue;
        }
        first = first.or(*value);
        // As in Java: a missing value before the first present one is not a difference
        if *value != first {
            differs = true;
            break;
        }
    }
    // A property which no object has is left out
    if first.is_none() || (only_differences && !differs) {
        return;
    }
    let mark = if differs { " differs" } else { "" };
    xml.start("tr");
    xml.attribute("class", &format!("property level{}{mark}", line.depth + 1));
    xml.attribute("valign", "top");
    xml.element("td", row.title);
    for value in &row.values {
        xml.start("td");
        match value {
            Some(value) if !value.is_empty() => xml.text(value),
            _ => xml.raw("&nbsp;"),
        }
        xml.end();
    }
    xml.end();
}
