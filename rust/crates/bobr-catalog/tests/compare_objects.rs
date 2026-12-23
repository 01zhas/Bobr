//! The reports which DBeaver's `cmp.simple` made of random object trees, made again from the same
//! trees. See `fixtures/compare-report/record.sh`.

use bobr_catalog::compare::objects::{Node, Options, Property, compare};

fn unescape(text: &str) -> String {
    let mut chars = text.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                _ => '\\',
            },
            c => c,
        });
    }
    out
}

/// Puts `node` at `depth` below the last node of each level above it.
fn attach(nodes: &mut Vec<Node>, depth: usize, mut node: Node) {
    match (depth, nodes.last_mut()) {
        (0, _) | (_, None) => {
            node.full_name = node.name.clone();
            nodes.push(node);
        }
        (_, Some(parent)) => attach(&mut parent.children, depth - 1, node),
    }
}

#[test]
fn reports_match_dbeaver() {
    let mut rest = include_str!("fixtures/compare-report/report.txt");
    let mut cases = 0;
    while let Some(header) = rest.strip_prefix("case\t") {
        let (header, after) = header.split_once('\n').unwrap();
        rest = after;
        let flags: Vec<bool> = header.split('\t').map(|flag| flag == "true").collect();
        let options = Options {
            only_structure: flags[0],
            scripts: flags[1],
            lazy_properties: flags[2],
            only_differences: flags[3],
            skip_system: flags[4],
        };
        let mut roots = Vec::new();
        while let Some(line) = rest.strip_prefix("node\t") {
            let (line, after) = line.split_once('\n').unwrap();
            rest = after;
            let fields: Vec<&str> = line.split('\t').collect();
            let node = Node {
                folder: fields[1] == "1",
                is_virtual: fields[2] == "1",
                system: fields[3] == "1",
                name: unescape(fields[4]),
                display_name: unescape(fields[5]),
                kind: fields[6].to_owned(),
                properties: fields[7..]
                    .chunks(5)
                    .map(|p| Property {
                        id: p[0].to_owned(),
                        title: p[1].to_owned(),
                        lazy: p[2] == "1",
                        hidden: p[3] == "1",
                        value: (p[4] != "\\0").then(|| unescape(p[4])),
                    })
                    .collect(),
                ..Node::default()
            };
            attach(&mut roots, fields[0].parse().unwrap(), node);
        }
        let (length, after) = rest
            .strip_prefix("report\t")
            .unwrap()
            .split_once('\n')
            .unwrap();
        let length: usize = length.parse().unwrap();
        let expected = &after[..length];
        rest = &after[length + 1..];
        let report = compare(&roots, &options).html(options.only_differences);
        assert_eq!(report, expected, "case {cases}: {header}");
        cases += 1;
    }
    assert_eq!((cases, rest), (64, ""));
}
