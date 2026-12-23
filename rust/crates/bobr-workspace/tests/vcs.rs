//! Two clients of one bare repository on disk. Needs `git`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bobr_workspace::vcs::{Repo, Side};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

fn identity(repo: &Repo) {
    git(repo.dir(), &["config", "user.name", "Tester"]);
    git(
        repo.dir(),
        &["config", "user.email", "tester@example.invalid"],
    );
    git(repo.dir(), &["config", "commit.gpgsign", "false"]);
}

fn temp() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bobr-vcs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn changes_are_committed_shared_and_a_conflict_is_resolved() {
    let root = temp();
    let server = root.join("server.git");
    fs::create_dir(&server).unwrap();
    git(&server, &["init", "-q", "--bare", "-b", "main"]);
    let address = server.to_str().unwrap();

    let first = root.join("first");
    assert!(Repo::open(&first).is_none());
    let one = Repo::init(&first).unwrap();
    identity(&one);
    git(&first, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    fs::write(first.join("query 1.sql"), "SELECT 1;\n").unwrap();
    fs::write(first.join("запрос.sql"), "SELECT 2;\n").unwrap();
    fs::write(first.join("local.pem"), "key\n").unwrap();
    fs::write(first.join("token.credentials-config.json"), "{}").unwrap();

    let status = one.status().unwrap();
    assert_eq!(status.branch, "main");
    assert!(one.log(10, None).unwrap().is_empty());
    let names: Vec<_> = status.files.iter().map(|c| c.path.as_str()).collect();
    assert!(names.contains(&"query 1.sql") && names.contains(&"запрос.sql"));
    // ignored in a new repository
    assert!(!names.contains(&"local.pem"));
    let script = status
        .files
        .iter()
        .find(|c| c.path == "query 1.sql")
        .unwrap();
    assert!(one.diff(script, false).unwrap().contains("+SELECT 1;"));

    one.stage_all().unwrap();
    let status = one.status().unwrap();
    let kept: Vec<_> = status.files.iter().filter(|c| c.staged == '.').collect();
    assert!(kept.len() == 1 && kept[0].secret);
    let script = status
        .files
        .iter()
        .find(|c| c.path == "query 1.sql")
        .unwrap();
    one.unstage(script).unwrap();
    assert!(first.join("query 1.sql").exists());
    one.stage_all().unwrap();
    assert!(one.commit("  ").is_err());
    one.commit("first").unwrap();
    assert_eq!(one.log(10, None).unwrap()[0].subject, "first");
    assert_eq!(one.log(10, Some("query 1.sql")).unwrap().len(), 1);
    assert!(one.log(10, Some("no.sql")).unwrap().is_empty());

    one.set_remote(address).unwrap();
    one.push().unwrap();
    assert_eq!(one.status().unwrap().upstream, Some((0, 0)));
    let two = Repo::clone_into(address, root.join("second")).unwrap();
    identity(&two);

    // a rename is one change with both names
    git(two.dir(), &["mv", "запрос.sql", "other.sql"]);
    let renamed = &two.status().unwrap().files[0];
    assert_eq!(
        (renamed.staged, renamed.from.as_deref()),
        ('R', Some("запрос.sql"))
    );
    two.commit("rename").unwrap();

    fs::write(two.dir().join("query 1.sql"), "SELECT 'two';\n").unwrap();
    two.stage_all().unwrap();
    two.commit("two").unwrap();
    two.push().unwrap();
    fs::write(first.join("query 1.sql"), "SELECT 'one';\n").unwrap();
    one.stage_all().unwrap();
    one.commit("one").unwrap();

    // the server refuses, nothing is forced
    assert!(one.push().is_err());
    assert_eq!(
        fs::read_to_string(first.join("query 1.sql")).unwrap(),
        "SELECT 'one';\n"
    );
    assert!(!one.pull().unwrap());
    let status = one.status().unwrap();
    assert!(status.merging);
    let conflict = status.files.iter().find(|c| c.conflict).unwrap().clone();
    one.abort_merge().unwrap();
    assert!(!one.status().unwrap().merging);

    assert!(!one.pull().unwrap());
    one.resolve(&conflict, Side::Theirs).unwrap();
    assert_eq!(
        fs::read_to_string(first.join("query 1.sql")).unwrap(),
        "SELECT 'two';\n"
    );
    one.commit("merge").unwrap();
    one.push().unwrap();

    one.switch("draft", true).unwrap();
    assert_eq!(one.branches().unwrap(), ["draft", "main"]);
    // changes which a switch would lose stop it
    fs::write(first.join("other.sql"), "draft\n").unwrap();
    one.stage_all().unwrap();
    one.commit("draft").unwrap();
    one.switch("main", false).unwrap();
    fs::write(first.join("other.sql"), "not committed\n").unwrap();
    assert!(one.switch("draft", false).is_err());
    assert_eq!(
        fs::read_to_string(first.join("other.sql")).unwrap(),
        "not committed\n"
    );
    assert!(one.switch("-f", false).is_err());

    fs::remove_dir_all(root).unwrap();
}
