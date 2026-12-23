use bobr_providers::maven::{Artifact, CENTRAL, Metadata, curl, download, newest};

#[test]
fn artifacts_of_the_drivers_are_read() {
    let artifact = Artifact::parse("maven:/org.postgresql:postgresql:RELEASE[42.7.15]").unwrap();
    assert_eq!(artifact.version, "42.7.15");
    assert_eq!(
        artifact.url(CENTRAL, &artifact.version),
        "https://repo1.maven.org/maven2/org/postgresql/postgresql/42.7.15/postgresql-42.7.15.jar"
    );
    let artifact = Artifact::parse("a.b:c:jre8:1.0").unwrap();
    assert_eq!(artifact.file_name("1.0"), "c-1.0-jre8.jar");
    for wrong in ["a", "a:../b:1", "a:b/c:1", "a:b:", "a:b:1:2:3"] {
        assert!(Artifact::parse(wrong).is_err(), "{wrong}");
    }
}

const METADATA: &str = "<metadata><groupId>g</groupId><version>9</version><versioning>
    <latest>2.1-beta</latest><release>2.1-beta</release>
    <versions><version>1.9</version><version>1.10</version><version>2.0</version>
    <version>2.1-beta</version></versions></versioning></metadata>";

#[test]
fn release_is_not_a_beta() {
    let metadata = Metadata::parse(METADATA).unwrap();
    assert_eq!(metadata.versions.len(), 4);
    assert_eq!(metadata.resolve("RELEASE").as_deref(), Some("2.0"));
    assert_eq!(metadata.resolve("LATEST").as_deref(), Some("2.1-beta"));
    assert_eq!(metadata.resolve("1.9").as_deref(), Some("1.9"));
    let betas = ["1-alpha".to_owned(), "1-beta".to_owned()];
    assert_eq!(newest(&betas).as_deref(), Some("1-beta"));
}

#[test]
fn a_file_is_kept_only_with_the_published_sum() {
    let directory = std::env::temp_dir().join(format!("bobr-maven-{}", std::process::id()));
    let artifact = Artifact::parse("g:a:RELEASE").unwrap();
    // the SHA-1 of "jar"
    let sum = "f92e777f4341930bad9b2422283c4680d00dbc06";
    let repository = |published: &'static str| {
        move |url: &str| {
            Ok(match url.rsplit('.').next().unwrap() {
                "xml" => METADATA.into(),
                "sha1" => published.into(),
                _ => b"jar".to_vec(),
            })
        }
    };
    let wrong = download(&artifact, CENTRAL, &directory, repository("0000"));
    assert!(wrong.is_err());
    assert!(!directory.join("a-2.0.jar").exists());
    let file = download(&artifact, CENTRAL, &directory, repository(sum)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"jar");
    // the file which is there is not fetched again
    let again = download(&artifact, CENTRAL, &directory, repository("0000")).unwrap();
    assert_eq!(again, file);
    std::fs::remove_dir_all(directory).unwrap();
}

/// Needs the network: `cargo test --test maven -- --ignored`.
#[test]
#[ignore]
fn the_postgresql_driver_downloads_from_central() {
    let directory = std::env::temp_dir().join(format!("bobr-central-{}", std::process::id()));
    let artifact = Artifact::parse("org.postgresql:postgresql:42.7.15").unwrap();
    let file = download(&artifact, CENTRAL, &directory, curl).unwrap();
    assert!(std::fs::metadata(file).unwrap().len() > 500_000);
    std::fs::remove_dir_all(directory).unwrap();
}
