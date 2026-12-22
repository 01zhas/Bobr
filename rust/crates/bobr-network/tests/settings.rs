//! The handler properties of a saved connection.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use bobr_core::credentials::Secret;
use bobr_network::settings::{Handler, Invalid, Plan};
use bobr_network::ssh::Auth;

fn plan(properties: &[(&str, &str)]) -> Result<Plan, Invalid> {
    let properties: BTreeMap<String, String> = properties
        .iter()
        .map(|&(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let secret = |name: &str| match name {
        "jumpServer0.password" => Some(Secret::new("jump")),
        "keyValue" => Some(Secret::new("-----BEGIN")),
        _ => None,
    };
    Handler {
        properties: &properties,
        secret: &secret,
        user: "",
        password: None,
        database_host: "db.internal",
        database_port: 5432,
        os_user: "me",
        ssh_dir: Path::new("/home/me/.ssh"),
        local_ports: (10_000, 60_000),
    }
    .plan()
}

#[test]
fn defaults_of_a_minimal_handler() {
    let plan = plan(&[("host", "gate"), ("port", "22")]).unwrap();
    assert_eq!(plan.config.server.user, "me");
    assert_eq!(plan.config.server.auth, Auth::Ask);
    assert!(plan.config.jumps.is_empty());
    assert!(plan.config.verify_host_key);
    assert!(plan.share);
    assert_eq!(plan.config.connect_timeout, Duration::from_secs(10));
    assert_eq!(plan.config.keepalive, None);
    assert_eq!(
        (plan.remote_host.as_str(), plan.remote_port),
        ("db.internal", 5432)
    );
    assert_eq!(
        (plan.local.host.as_str(), plan.local.port),
        ("127.0.0.1", 0)
    );
    assert_eq!(
        plan.config.known_hosts[1],
        Path::new("/home/me/.ssh/known_hosts2")
    );
}

#[test]
fn jump_servers_come_first_and_stop_at_the_first_disabled_one() {
    let plan = plan(&[
        ("host", "gate"),
        ("port", "2222"),
        ("authType", "PUBLIC_KEY"),
        ("jumpServer0.enabled", "true"),
        ("jumpServer0.host", "outer"),
        ("jumpServer0.port", "22"),
        ("jumpServer0.name", "hop"),
        ("jumpServer2.enabled", "true"),
        ("aliveInterval", "30000"),
        ("sshConnectTimeout", "500"),
        ("shareTunnels", "false"),
        ("bypassHostVerification", "true"),
        ("localPort", "6000"),
        ("remoteHost", "other"),
    ])
    .unwrap();
    assert_eq!(plan.config.jumps.len(), 1);
    assert_eq!(plan.config.jumps[0].user, "hop");
    assert_eq!(
        plan.config.jumps[0].auth,
        Auth::Password(Secret::new("jump"))
    );
    assert!(matches!(plan.config.server.auth, Auth::KeyData { .. }));
    assert_eq!(plan.config.keepalive, Some(Duration::from_secs(30)));
    assert_eq!(plan.config.connect_timeout, Duration::from_millis(500));
    assert!(!plan.share);
    assert!(!plan.config.verify_host_key);
    assert_eq!(
        (plan.local.port, plan.remote_host.as_str()),
        (6000, "other")
    );
}

#[test]
fn problems_name_the_server() {
    let problem = plan(&[("host", "gate")]).err().unwrap();
    assert_eq!(problem.to_string(), "Target host: port is not specified");
    let problem = plan(&[("jumpServer0.enabled", "true")]).err().unwrap();
    assert_eq!(
        problem.to_string(),
        "Jump host #1: hostname is not specified"
    );
    let problem = plan(&[
        ("host", "gate"),
        ("port", "22"),
        ("authType", "PUBLIC_KEY"),
        ("keyPath", "/no/such/key"),
    ])
    .err()
    .unwrap();
    assert_eq!(problem.problem, "private key file does not exist");
}
