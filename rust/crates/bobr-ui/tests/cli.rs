//! `bobr-cli` as a script of a shell runs it.
//!
//! The test with a database needs `JAVA_HOME`, `BOBR_JDBC_WORKER`, `BOBR_JDBC_DRIVERS`,
//! `BOBR_PG_PORT` and `BOBR_PG_USER`, as `tests/transfer.rs` does.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn cli(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bobr-cli"));
    command
        .arg("--data")
        .arg(root)
        .args(args)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn run(root: &Path, args: &[&str], input: &str) -> Output {
    let mut child = cli(root, args).spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn data(name: &str, port: &str, user: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("bobr-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("workspace")).unwrap();
    let state = serde_json::json!({"version": 1, "projects": {"General": {"profiles": {
        "p1": {"name": "local", "driver": "postgres-jdbc", "configuration": {
            "host": "127.0.0.1", "port": port, "database": "postgres", "user": user,
        }},
    }}}});
    fs::write(root.join("workspace/state.json"), state.to_string()).unwrap();
    root
}

#[test]
fn what_needs_no_database() {
    let root = data("local", "1", "nobody");
    let help = run(&root, &["help"], "");
    assert!(help.status.success());
    assert!(text(&help.stdout).contains("Exit codes"));
    let listed = run(&root, &["connections"], "");
    assert_eq!(text(&listed.stdout), "General\tlocal\tpostgres-jdbc\n");

    let code = |args: &[&str]| run(&root, args, "").status.code();
    assert_eq!(code(&["run", "-c", "other", "-e", "SELECT 1"]), Some(3));
    assert_eq!(code(&["run", "-e", "SELECT 1"]), Some(2));
    assert_eq!(
        code(&["run", "-c", "local", "--format", "pdf", "-e", "SELECT 1"]),
        Some(2)
    );
    for refused in [
        "driver=postgresql|password=hidden-word",
        "driver=postgresql|prop.password=hidden-word",
        "driver=postgresql|url=jdbc:postgresql://h/d?password=hidden-word",
        "driver=postgresql|hidden-word",
    ] {
        let refused = run(&root, &["run", "--connect", refused, "-e", "SELECT 1"], "");
        assert_eq!(refused.status.code(), Some(2));
        assert!(!text(&refused.stderr).contains("hidden-word"));
    }
    assert!(text(&run(&root, &["completion", "bash"], "").stdout).contains("auth-models"));
    assert_eq!(code(&["completion"]), Some(2));
    assert!(text(&run(&root, &["network-handlers"], "").stdout).contains("ssh_tunnel"));

    // a password which is given anyway is not said back
    let refused = run(&root, &["run", "-c", "local", "--password=hidden-word"], "");
    assert_eq!(refused.status.code(), Some(2));
    assert!(!text(&refused.stderr).contains("hidden-word"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "needs PostgreSQL and the JDBC worker"]
fn a_script_of_a_file_and_of_the_input_is_written_as_csv() {
    let port = std::env::var("BOBR_PG_PORT").unwrap_or_else(|_| "5432".into());
    let user = std::env::var("BOBR_PG_USER").expect("BOBR_PG_USER");
    let root = data("live", &port, &user);
    let script = "SELECT n AS id, 'a,' || n AS name FROM generate_series(1, 2) n;";
    let reference = "\"id\",\"name\"\n1,\"a,1\"\n2,\"a,2\"\n";

    let piped = run(&root, &["run", "-c", "local"], script);
    assert!(piped.status.success(), "{}", text(&piped.stderr));
    assert_eq!(text(&piped.stdout), reference);

    let file = root.join("script.sql");
    let out = root.join("out.csv");
    fs::write(&file, format!("{script}\nSELECT 3 AS x;")).unwrap();
    let (file, out_name) = (file.to_str().unwrap(), out.to_str().unwrap());
    let args = ["run", "-c", "p1", "-f", file, "-o", out_name];
    let written = run(&root, &args, "");
    assert!(written.status.success(), "{}", text(&written.stderr));
    assert_eq!(text(&fs::read(&out).unwrap()), reference);
    assert_eq!(
        text(&fs::read(root.join("out_2.csv")).unwrap()),
        "\"x\"\n3\n"
    );
    // a file which exists stays as it is
    assert_eq!(run(&root, &args, "").status.code(), Some(6));

    // more rows than one page
    let many = run(
        &root,
        &[
            "run",
            "-c",
            "local",
            "-e",
            "SELECT generate_series(1, 2500)",
        ],
        "",
    );
    assert_eq!(text(&many.stdout).lines().count(), 2501);

    // a value longer than a preview is written whole
    let long = "SELECT repeat('я', 100000) AS t, decode(repeat('ab', 70000), 'hex') AS b";
    let large = run(&root, &["run", "-c", "local", "-e", long], "");
    assert!(large.status.success(), "{}", text(&large.stderr));
    assert!(text(&large.stdout).contains(&"я".repeat(100000)));
    assert!(text(&large.stdout).len() > 340_000);

    // a connection which is not saved, and a value for a parameter
    let spec =
        format!("driver=postgresql|host=127.0.0.1|port={port}|database=postgres|user={user}");
    let given = run(
        &root,
        &[
            "run",
            "--connect",
            &spec,
            "--param",
            "n=7",
            "-e",
            "SELECT :n AS x",
        ],
        "",
    );
    assert!(given.status.success(), "{}", text(&given.stderr));
    assert_eq!(text(&given.stdout), "\"x\"\n7\n");

    // `@export` sends the next result to its own file and format, the others stay
    let folder = root.join("exported");
    fs::create_dir(&folder).unwrap();
    let export = format!(
        "@export {{\"type\": \"json\", \"consumer\": {{\"outputFolder\": {}, \
         \"outputFilePattern\": \"one\"}}}}\nSELECT 1 AS a;\nSELECT 2 AS b;",
        serde_json::json!(folder)
    );
    let exported = run(&root, &["run", "-c", "local"], &export);
    assert!(exported.status.success(), "{}", text(&exported.stderr));
    assert_eq!(text(&exported.stdout), "\"b\"\n2\n");
    assert!(text(&fs::read(folder.join("one.json")).unwrap()).contains("\"a\""));
    let zipped = format!(
        "@export {{\"type\": \"csv\", \"consumer\": {{\"outputFolder\": {}, \
         \"outputFilePattern\": \"of_${{datasource}}\", \"compressResults\": true}}}}\n\
         SELECT 1 AS a;",
        serde_json::json!(folder)
    );
    let ran = run(&root, &["run", "-c", "local"], &zipped);
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    let written: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("of_local"))
        .collect();
    assert_eq!(written.len(), 1, "{written:?}");
    assert!(
        fs::read(folder.join(&written[0]))
            .unwrap()
            .starts_with(b"PK")
    );
    let unknown = "@export {\"type\": \"csv\", \"consumer\": \
                   {\"outputEncoding\": \"klingon\"}}\nSELECT 1;";
    let refused = run(&root, &["run", "-c", "local"], unknown);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stdout).is_empty());

    let failed = run(&root, &["run", "-c", "local"], "SELECT 1;\nSELECT nothing;");
    assert_eq!(failed.status.code(), Some(1));
    assert!(text(&failed.stderr).contains("line 2:"));

    // nothing is sent of a script which drops, until it is asked for
    let drop = "CREATE TEMP TABLE bobr_cli (x int);\nDROP TABLE bobr_cli;";
    assert_eq!(
        run(&root, &["run", "-c", "local"], drop).status.code(),
        Some(5)
    );
    let agreed = run(&root, &["run", "-c", "local", "--yes"], drop);
    assert!(agreed.status.success(), "{}", text(&agreed.stderr));

    // a saved task of a script runs, and its run is kept
    let change = root.join("change.sql");
    fs::write(
        &change,
        "CREATE TEMP TABLE bobr_task (x int);\nDROP TABLE bobr_task;",
    )
    .unwrap();
    let tasks = serde_json::json!([{"name": "clean up", "project": "General",
        "connection": "p1", "action": {"kind": "script", "file": change}}]);
    fs::write(root.join("tasks.json"), tasks.to_string()).unwrap();
    assert_eq!(text(&run(&root, &["task"], "").stdout), "clean up\n");
    assert_eq!(run(&root, &["task", "clean up"], "").status.code(), Some(1));
    let ran = run(&root, &["task", "clean up", "--yes"], "");
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    let history = text(&fs::read(root.join("task-history.json")).unwrap());
    assert_eq!(history.matches("\"clean up\"").count(), 2, "{history}");

    // an export task reads the statement again and writes the file, without being asked
    let csv = root.join("numbers.csv");
    let tasks = serde_json::json!([{"name": "numbers", "project": "General",
        "connection": "p1", "action": {"kind": "export",
            "sql": "SELECT i FROM generate_series(1, 2500) i", "schema": null,
            "name": "numbers", "path": csv, "settings": {"format": "CSV"}}}]);
    fs::write(root.join("tasks.json"), tasks.to_string()).unwrap();
    let ran = run(&root, &["task", "numbers"], "");
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    assert_eq!(text(&fs::read(&csv).unwrap()).lines().count(), 2501);
    // the file is not replaced without the choice in the task
    assert_eq!(run(&root, &["task", "numbers"], "").status.code(), Some(1));

    // an import task changes the database, so it is run only when agreed; the columns of the
    // file are found by their names
    let made = "DROP TABLE IF EXISTS bobr_import;\nCREATE TABLE bobr_import (a int, b text);";
    let ran = run(&root, &["run", "-c", "local", "--yes"], made);
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    let file = root.join("load.csv");
    fs::write(&file, "b,a\none,1\ntwo,2\n").unwrap();
    let column = |name: &str, type_name: &str, source: usize| serde_json::json!({"name": name, "type_name": type_name, "from": name, "source": source});
    let tasks = serde_json::json!([{"name": "load", "project": "General",
        "connection": "p1", "action": {"kind": "import", "path": file, "schema": "public",
            "table": "bobr_import", "cells": 2, "settings": {},
            "columns": [column("a", "int4", 0), column("b", "text", 1)]}}]);
    fs::write(root.join("tasks.json"), tasks.to_string()).unwrap();
    assert_eq!(run(&root, &["task", "load"], "").status.code(), Some(1));
    let ran = run(&root, &["task", "load", "--yes"], "");
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    let read = "SELECT a, b FROM bobr_import ORDER BY a";
    let rows = run(&root, &["run", "-c", "local", "-e", read], "");
    assert_eq!(text(&rows.stdout), "\"a\",\"b\"\n1,one\n2,two\n");
    let drop_it = "DROP TABLE bobr_import;";
    let dropped = run(&root, &["run", "-c", "local", "--yes"], drop_it);
    assert!(dropped.status.success(), "{}", text(&dropped.stderr));

    // the preferences of PostgreSQL reach the session
    let preferred =
        r#"{"postgresql.show_templates": true, "postgresql.database_statistics": true}"#;
    fs::write(root.join("settings.json"), preferred).unwrap();
    let read = "SELECT current_setting('bobr.show_templates') AS t, \
                current_setting('bobr.database_statistics') AS s";
    let asked = run(&root, &["run", "-c", "local", "-e", read], "");
    assert_eq!(
        text(&asked.stdout),
        "\"t\",\"s\"\non,on\n",
        "{}",
        text(&asked.stderr)
    );

    let unreachable = data("closed", "1", &user);
    let refused = run(&unreachable, &["run", "-c", "local", "-e", "SELECT 1"], "");
    assert_eq!(refused.status.code(), Some(4));

    // an interrupt cancels the statement and ends the program
    #[cfg(unix)]
    {
        let sleep = ["run", "-c", "local", "-e", "SELECT pg_sleep(60)"];
        let child = cli(&root, &sleep).spawn().unwrap();
        std::thread::sleep(Duration::from_secs(5));
        let started = Instant::now();
        let id = child.id().to_string();
        assert!(
            Command::new("kill")
                .args(["-INT", &id])
                .status()
                .unwrap()
                .success()
        );
        let ended = child.wait_with_output().unwrap();
        assert_eq!(ended.status.code(), Some(130), "{}", text(&ended.stderr));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(unreachable).unwrap();
}

#[test]
fn translate_prints_the_script_as_dbeaver_translates_it() {
    let root = std::env::temp_dir().join(format!("bobr-cli-translate-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("script.sql");
    std::fs::write(&file, "select 1;\n\nselect 2").unwrap();
    let argument = format!("postgresql,{}", file.display());
    let done = run(&root, &["translate", &argument], "");
    assert_eq!(done.status.code(), Some(0));
    let printed = String::from_utf8(done.stdout).unwrap();
    let expected = bobr_sql::translate::translate("select 1;\n\nselect 2");
    assert_eq!(printed.trim_end(), expected.trim_end());
    let refused = run(&root, &["translate", "postgresql"], "");
    assert_ne!(refused.status.code(), Some(0));
    std::fs::remove_dir_all(&root).unwrap();
}
