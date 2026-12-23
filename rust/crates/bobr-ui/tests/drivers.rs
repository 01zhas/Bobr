use std::sync::Arc;

use bobr_ui::connection::Java;
use bobr_ui::drivers::{DriverManager, Fetch};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, TestAppContext, px, size};

#[gpui_kit::test]
fn an_own_driver_is_kept_and_takes_its_own_files(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("bobr-drivers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("built-in.jar"), "jar").unwrap();
    std::fs::write(root.join("other.txt"), "jar").unwrap();
    let typed = root.join("mine");
    std::fs::create_dir_all(&typed).unwrap();
    std::fs::write(typed.join("own.jar"), "jar").unwrap();

    // one artifact with no dependency and no checksum that matches
    let fetch: Fetch = Arc::new(|url: &str| {
        if url.ends_with("maven-metadata.xml") {
            Ok(b"<metadata><versioning><versions><version>9.0</version>\
                 <version>10.0</version></versions></versioning></metadata>"
                .to_vec())
        } else {
            Ok(b"<project/>".to_vec())
        }
    });
    cx.update(bobr_ui::init);
    let directory = root.clone();
    let mut manager: Option<Entity<DriverManager>> = None;
    let window = cx.open_window(size(px(900.), px(900.)), |window, cx| {
        let view = cx.new(|cx| DriverManager::new(directory, fetch, window, cx));
        manager = Some(view.clone());
        gpui_kit::base::Root::new(view, window, cx)
    });
    let manager = manager.unwrap();
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        manager.update(cx, |manager, cx| {
            manager.copy(window, cx);
            assert_eq!(manager.selected(), "custom-1");
            manager.add_file(typed.join("own.jar").to_str().unwrap(), cx);
            manager.save(window, cx);
            manager.list_versions(cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let java = Java {
        java: "java".into(),
        worker: root.join("worker"),
        drivers: root.clone(),
    };
    let names = |jars: Vec<String>| -> Vec<String> {
        jars.iter()
            .map(|jar| jar.rsplit('/').next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(java.jars_of("custom-1")), ["own.jar"]);
    assert_eq!(names(java.jars_of("postgres-jdbc")), ["built-in.jar"]);
    cx.update(|cx| {
        let drivers = manager.read(cx).drivers();
        let own = drivers.get("custom-1").expect("kept");
        assert_eq!(own.class, "org.postgresql.Driver");
        assert_eq!(own.properties.len(), 3);
    });

    cx.update_window(window.into(), |_, window, cx| {
        manager.update(cx, |manager, cx| manager.remove(window, cx));
    })
    .unwrap();
    cx.update(|cx| assert!(manager.read(cx).drivers().get("custom-1").is_none()));
    // the files of a removed driver stay
    assert!(root.join("custom-1/own.jar").is_file());
    std::fs::remove_dir_all(root).unwrap();
}
