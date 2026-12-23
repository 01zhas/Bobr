use std::collections::HashMap;

use bobr_core::{Error, ErrorCode};
use bobr_providers::maven::{Artifact, CENTRAL, curl};
use bobr_providers::pom::{Resolved, resolve};

const REPOSITORY: &str = "https://repo.example/";

fn dependency(name: &str, extra: &str) -> String {
    format!("<dependency><groupId>g</groupId><artifactId>{name}</artifactId>{extra}</dependency>")
}

fn project(extra: &str) -> String {
    format!("<project>{extra}</project>")
}

/// The POMs of the group `g`, by artifact and version.
fn run(poms: &[(&str, &str, String)], optional: bool) -> Resolved {
    let files: HashMap<String, String> = poms
        .iter()
        .map(|(artifact, version, pom)| {
            let url = format!("{REPOSITORY}g/{artifact}/{version}/{artifact}-{version}.pom");
            (url, pom.clone())
        })
        .collect();
    let metadata = "<metadata><versioning><versions><version>1</version><version>1.5</version>\
                    <version>2</version></versions></versioning></metadata>";
    let root = Artifact::parse("g:app:1").unwrap();
    resolve(&root, optional, "21", REPOSITORY, |url| {
        if url.ends_with("maven-metadata.xml") {
            return Ok(metadata.into());
        }
        files
            .get(url)
            .map(|pom| pom.clone().into_bytes())
            .ok_or_else(|| Error::new(ErrorCode::InvalidArgument, "not found"))
    })
    .unwrap()
}

fn names(resolved: &Resolved) -> Vec<String> {
    resolved
        .libraries
        .iter()
        .map(|a| format!("{}:{}", a.artifact, a.version))
        .collect()
}

#[test]
fn takes_versions_from_parents_imports_and_properties() {
    let parent = project(&format!(
        "<groupId>g</groupId><version>7</version><properties><a.version>1</a.version></properties>\
         <dependencyManagement><dependencies>{}{}</dependencies></dependencyManagement>",
        dependency("a", "<version>${a.version}</version>"),
        dependency(
            "bom",
            "<version>3</version><type>pom</type><scope>import</scope>"
        ),
    ));
    let bom = project(&format!(
        "<dependencyManagement><dependencies>{}</dependencies></dependencyManagement>",
        dependency("b", "<version>2</version>"),
    ));
    let app = project(&format!(
        "<parent><groupId>g</groupId><artifactId>parent</artifactId><version>7</version></parent>\
         <dependencies>{}{}{}</dependencies>",
        dependency("a", ""),
        dependency("b", ""),
        dependency("c", "<version>${project.version}</version>"),
    ));
    let resolved = run(
        &[
            ("app", "1", app),
            ("parent", "7", parent),
            ("bom", "3", bom),
            ("a", "1", project("")),
            ("b", "2", project("")),
            ("c", "7", project("")),
        ],
        false,
    );
    // the version of the parent, as the POM of the root has none of its own
    assert_eq!(names(&resolved), ["app:1", "a:1", "b:2", "c:7"]);
    assert!(resolved.missing.is_empty());
}

#[test]
fn leaves_out_scopes_optional_and_excluded() {
    let app = project(&format!(
        "<dependencies>{}{}{}{}{}</dependencies>",
        dependency("test", "<version>1</version><scope>test</scope>"),
        dependency("provided", "<version>1</version><scope>provided</scope>"),
        dependency("optional", "<version>1</version><optional>true</optional>"),
        dependency(
            "a",
            "<version>[1,2)</version><exclusions><exclusion><groupId>g</groupId>\
             <artifactId>c</artifactId></exclusion></exclusions>"
        ),
        dependency("gone", "<version>1</version>"),
    ));
    // the exclusion of `a` also holds below it
    let a = project(&format!(
        "<dependencies>{}</dependencies>",
        dependency("b", "<version>1</version>")
    ));
    let b = project(&format!(
        "<dependencies>{}</dependencies>",
        dependency("c", "<version>1</version>")
    ));
    let poms = [
        ("app", "1", app),
        ("a", "1.5", a),
        ("b", "1", b),
        ("c", "1", project("")),
        ("provided", "1", project("")),
        ("optional", "1", project("")),
    ];
    let resolved = run(&poms, false);
    assert_eq!(names(&resolved), ["app:1", "a:1.5", "b:1"]);
    assert_eq!(resolved.missing.len(), 1, "{:?}", resolved.missing);
    assert!(resolved.missing[0].starts_with("g:gone:1:"));
    let all = run(&poms, true);
    assert_eq!(
        names(&all),
        ["app:1", "provided:1", "optional:1", "a:1.5", "b:1"]
    );
}

#[test]
fn reads_profiles_and_survives_cycles() {
    let profile = |activation: &str, name: &str| {
        format!(
            "<profile><activation>{activation}</activation><dependencies>{}</dependencies></profile>",
            dependency(name, "<version>1</version>")
        )
    };
    let app = project(&format!(
        "<profiles>{}{}{}</profiles>",
        profile("<activeByDefault>true</activeByDefault>", "a"),
        profile("<jdk>[25,)</jdk>", "new"),
        profile("<property><name>!skip</name></property>", "b"),
    ));
    let cycle = |name: &str| {
        project(&format!(
            "<dependencies>{}</dependencies>",
            dependency(name, "<version>1</version>")
        ))
    };
    let resolved = run(
        &[
            ("app", "1", app),
            ("a", "1", cycle("b")),
            ("b", "1", cycle("a")),
        ],
        false,
    );
    assert_eq!(names(&resolved), ["app:1", "a:1", "b:1"]);
}

#[test]
#[ignore = "reads Maven Central"]
fn resolves_a_driver_from_maven_central() {
    let root = Artifact::parse("maven:/org.slf4j:slf4j-simple:2.0.13").unwrap();
    let resolved = resolve(&root, false, "21", CENTRAL, curl).unwrap();
    for artifact in &resolved.libraries {
        println!(
            "{}:{}:{}",
            artifact.group, artifact.artifact, artifact.version
        );
    }
    println!("missing: {:?}", resolved.missing);
    assert!(resolved.missing.is_empty());
    assert_eq!(resolved.libraries.len(), 2);
}
