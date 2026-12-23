use bobr_core::{Error, ErrorCode};
use bobr_providers::maven::{Artifact, install};
use sha1::{Digest, Sha1};

#[test]
fn a_new_version_replaces_the_old_one_and_leaves_other_files() {
    let directory = std::env::temp_dir().join(format!("bobr-install-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    for name in ["driver-1.0.jar", "driver-extra-1.0.jar", "mine.jar"] {
        std::fs::write(directory.join(name), "old").unwrap();
    }
    let fetch = |url: &str| -> Result<Vec<u8>, Error> {
        if url.ends_with("driver-2.0.pom") {
            Ok(
                b"<project><groupId>g</groupId><artifactId>driver</artifactId>\
                 <version>2.0</version></project>"
                    .to_vec(),
            )
        } else if url.ends_with("driver-2.0.jar") {
            Ok(b"new".to_vec())
        } else if url.ends_with("driver-2.0.jar.sha1") {
            let sum: String = Sha1::digest(b"new")
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            Ok(sum.into_bytes())
        } else {
            Err(Error::new(ErrorCode::InvalidArgument, url))
        }
    };
    let artifact = Artifact::parse("g:driver:2.0").unwrap();
    install(&artifact, "21", "https://repo/", &directory, fetch).unwrap();
    let mut names: Vec<_> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["driver-2.0.jar", "driver-extra-1.0.jar", "mine.jar"]
    );
    std::fs::remove_dir_all(directory).unwrap();
}
