use bobr_sql::analysis::{Clause, Context, Document, Grammar, analyze, parse};
use bobr_sql::{Dialect, Options};

#[test]
fn typical_queries_of_every_grammar_parse() {
    let cases = [
        (Grammar::Sqlite, "select * from t where a = ?1 limit 5"),
        (
            Grammar::Sqlite,
            "insert or replace into t(a, b) values (1, 2)",
        ),
        (Grammar::Sqlite, "pragma table_info('t')"),
        (
            Grammar::PostgreSql,
            "select a::text, b->>'k' from s.t where c ilike 'x%'",
        ),
        (
            Grammar::PostgreSql,
            "with x as (select 1) select * from x, lateral (select 2) y",
        ),
        (
            Grammar::PostgreSql,
            "create function f() returns int as $$ select 1 $$ language sql",
        ),
        (Grammar::MySql, "select `a` from `db`.`t` limit 1, 2"),
        (
            Grammar::MySql,
            "insert into t set a = 1 on duplicate key update a = 2",
        ),
        (
            Grammar::Oracle,
            "select * from t where rownum <= 10 and a(+) = b",
        ),
        (
            Grammar::Oracle,
            "select level from dual connect by level <= 3",
        ),
        (
            Grammar::Oracle,
            "merge into t using s on (t.id = s.id) when matched then update set t.a = s.a",
        ),
        (
            Grammar::SqlServer,
            "select top 10 [a] from [dbo].[t] with (nolock)",
        ),
        (Grammar::SqlServer, "exec sp_help 't'"),
        (
            Grammar::StarRocks,
            "select a, count(*) from t group by a order by 2 desc limit 10",
        ),
        (Grammar::Generic, "select 1"),
    ];
    for (grammar, sql) in cases {
        assert_eq!(analyze(grammar, sql).diagnostic, None, "{grammar:?} {sql}");
        let tree = parse(grammar, sql).unwrap().unwrap();
        assert_eq!(tree.len(), 1, "{sql}");
    }
}

#[test]
fn an_error_is_placed_in_utf16_offsets() {
    let sql = "select '😀' as a,\r\n  from t where";
    let diagnostic = analyze(Grammar::PostgreSql, "select '😀' 1 2")
        .diagnostic
        .unwrap();
    assert_eq!((diagnostic.offset, diagnostic.length), (12, 1));
    assert!(analyze(Grammar::PostgreSql, sql).diagnostic.is_some());

    let unclosed = analyze(Grammar::PostgreSql, "select '😀', 'abc")
        .diagnostic
        .unwrap();
    assert_eq!(unclosed.offset + unclosed.length, 17);
    assert_eq!(unclosed.offset, 13);

    let ran_out = analyze(Grammar::Generic, "select * from")
        .diagnostic
        .unwrap();
    assert_eq!((ran_out.offset, ran_out.length), (13, 0));
}

/// The context at `|`, which is removed from the text.
fn context(sql: &str, check: impl FnOnce(Context<'_>)) {
    let cursor = sql[..sql.find('|').unwrap()].encode_utf16().count();
    let analysis = analyze(Grammar::PostgreSql, &sql.replace('|', ""));
    check(analysis.context(cursor));
}

/// `schema.table alias` of every visible table.
fn tables(context: &Context<'_>) -> Vec<String> {
    context
        .tables
        .iter()
        .map(|t| {
            let alias = t
                .alias
                .as_deref()
                .map(|a| format!(" {a}"))
                .unwrap_or_default();
            format!("{}{alias}", t.name.join("."))
        })
        .collect()
}

#[test]
fn tables_after_the_cursor_and_unfinished_text_are_known() {
    context("select a.| from s.t as a join u b on a.x = b.x", |c| {
        assert_eq!(c.clause, Clause::Select);
        assert_eq!(tables(&c), ["s.t a", "u b"]);
    });
    context("select * from t x, \"U\" where x.|", |c| {
        assert_eq!(c.clause, Clause::Where);
        assert_eq!(tables(&c), ["t x", "U"]);
    });
    context("select * from t where name = 'unclo|", |c| {
        assert_eq!(c.clause, Clause::Where);
        assert_eq!(tables(&c), ["t"]);
    });
}

#[test]
fn subqueries_see_outer_tables_and_ctes() {
    let sql = "with a as (select 1), b(x) as (select * from a) \
               select * from t o where exists (select | from u where u.id = o.id)";
    context(sql, |c| {
        assert_eq!(c.clause, Clause::Select);
        assert_eq!(tables(&c), ["u", "t o"]);
        let names: Vec<&str> = c.ctes.iter().map(|cte| cte.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(c.ctes[1].columns, ["x"]);
    });
    context("select d.| from (select x from inner_t) d", |c| {
        assert_eq!(tables(&c), [" d"]);
    });
    context("select * from (select x| from inner_t) d", |c| {
        assert_eq!(tables(&c), ["inner_t", " d"]);
    });
    context("select a| from t union select b from u", |c| {
        assert_eq!(tables(&c), ["t"]);
    });
    context("select a from t union select b| from u", |c| {
        assert_eq!(tables(&c), ["u"]);
    });
}

#[test]
fn functions_and_other_parentheses() {
    context("select coalesce(a, substr(b, 1, |)) from t", |c| {
        assert_eq!(c.call, Some(("substr", 2)));
        assert_eq!(c.clause, Clause::Select);
    });
    context("select extract(year from d|) from t", |c| {
        assert_eq!(c.call, Some(("extract", 0)));
        assert_eq!(tables(&c), ["t"]);
    });
    context("insert into s.t (a, |) values (1)", |c| {
        assert_eq!(c.call, None);
        assert_eq!(tables(&c), ["s.t"]);
    });
    context("create table t (a int, |)", |c| assert_eq!(c.call, None));
    context("update t set a = 1 where b in (1, |", |c| {
        assert_eq!(c.call, None);
        assert_eq!(c.clause, Clause::Where);
        assert_eq!(tables(&c), ["t"]);
    });
}

#[test]
fn a_broken_statement_does_not_hide_the_next_ones() {
    let mut document = Document::new(Dialect::PostgreSql, Options::default());
    document.update("select from where;\nselect * from t where a = :a and b = ${b};\nselect (");
    let analyses: Vec<bool> = document
        .statements()
        .iter()
        .map(|s| document.parse(s).is_ok())
        .collect();
    assert_eq!(analyses, [false, true, false]);
    assert_eq!(document.diagnostics().count(), 2);
    let context = document.context(34).unwrap();
    assert_eq!(tables(&context), ["t"]);
}

#[test]
fn edits_give_the_same_result_as_reading_the_whole_text() {
    const PARTS: &[&str] = &[
        "select ",
        "* from t",
        " where a = ",
        "'",
        "\"",
        "(",
        ")",
        ";",
        "\n",
        "\n\n",
        "-- ",
        "/*",
        "*/",
        "$$",
        ":p",
        "😀",
        " with x as ",
        "1",
        ", ",
        "\r\n",
    ];
    for (dialect, seed) in [
        (Dialect::PostgreSql, 1u64),
        (Dialect::SqlServer, 2),
        (Dialect::MySql, 3),
    ] {
        let mut state = seed;
        let mut random = |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit as u64) as usize
        };
        let mut text = String::new();
        let mut edited = Document::new(dialect, Options::default());
        for _ in 0..1500 {
            let mut at = random(text.len() + 1);
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            if random(4) == 0 {
                let mut end = (at + random(20)).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                text.replace_range(at..end, "");
            } else {
                text.insert_str(at, PARTS[random(PARTS.len())]);
            }
            edited.update(&text);
            let mut fresh = Document::new(dialect, Options::default());
            fresh.update(&text);
            assert_eq!(edited.statements(), fresh.statements(), "{text:?}");
        }
    }
}

#[test]
fn only_changed_statements_are_analyzed_again() {
    let mut document = Document::new(Dialect::Basic, Options::default());
    document.update("select 1;\nselect 2;\nselect 3;");
    assert_eq!(document.reanalyzed(), 3);
    document.update("select 0;\nselect 1;\nselect 22;\nselect 3;");
    assert_eq!(document.reanalyzed(), 2);
}

#[test]
fn a_very_long_statement_does_not_overflow_the_stack() {
    let sql = format!("select * from t where {}1=1", "a=1 or ".repeat(100_000));
    assert_eq!(parse(Grammar::PostgreSql, &sql), Ok(None));
    assert_eq!(analyze(Grammar::PostgreSql, &sql).diagnostic, None);
    let longest_strict = format!("select {}1", "1+".repeat(9_000));
    assert!(
        parse(Grammar::PostgreSql, &longest_strict)
            .unwrap()
            .is_some()
    );
    let nested = format!("select {}1{}", "(".repeat(5_000), ")".repeat(5_000));
    assert!(analyze(Grammar::PostgreSql, &nested).diagnostic.is_some());
}
