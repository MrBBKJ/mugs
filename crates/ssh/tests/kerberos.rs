//! `ssh::connect` with a Kerberos ticket, against a real sshd and a local KDC. Skipped without
//! them. The library itself (realm, delegation, errors) is tested in crates/gss.

#![cfg(target_os = "linux")]

#[path = "../../gss/tests/common/kdc.rs"]
mod kdc;

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::Duration;

use kdc::{Kdc, PASSWORD, Running};
use ssh::{Cert, Error, Hop, Kerberos, Options, Target};

const CHILD: &str = "MUGS_SSH_GSS_CHILD";

/// Sets the servers up, then runs `client_side` in a process with their `KRB5_CONFIG` and ticket
/// cache: the library reads them from the environment only.
#[test]
fn connects_with_the_ticket() {
    let (Some(sshd), Some(kinit), Some(keygen)) = (
        kdc::tool("sshd"),
        kdc::tool("kinit"),
        kdc::tool("ssh-keygen"),
    ) else {
        return;
    };
    let user = std::env::var("USER").unwrap_or_else(|_| "root".into());
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let Some(_kdc) = Kdc::start(dir, &[&user], &["host/server.test.local"]) else {
        return;
    };
    let ok = Command::new(keygen)
        .args(["-q", "-t", "ed25519", "-N", "", "-f", "hostkey"])
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(ok.success());
    let port = kdc::free_port();
    let at = dir.display();
    std::fs::write(
        dir.join("sshd_config"),
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey \"{at}/hostkey\"\n\
             PidFile \"{at}/sshd.pid\"\nGSSAPIAuthentication yes\n\
             GSSAPIStrictAcceptorCheck no\nPubkeyAuthentication no\nPasswordAuthentication no\n\
             KbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\n"
        ),
    )
    .unwrap();
    let _sshd = Running(
        Kdc::env(&mut Command::new(sshd), dir)
            .args(["-D", "-e", "-f"])
            .arg(dir.join("sshd_config"))
            .stderr(std::fs::File::create(dir.join("sshd.log")).unwrap())
            .spawn()
            .unwrap(),
    );
    kdc::wait_for(port);
    let cache = format!("FILE:{at}/ccache");
    let mut kinit = Kdc::env(&mut Command::new(kinit), dir)
        .args(["-c", &cache, &user])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(kinit.stdin.take().unwrap(), "{PASSWORD}").unwrap();
    assert!(kinit.wait().unwrap().success());

    let out = Kdc::env(&mut Command::new(std::env::current_exe().unwrap()), dir)
        .args(["client_side", "--exact", "--nocapture"])
        .env("KRB5CCNAME", cache)
        .env(CHILD, format!("{port} {user} {at}/known_hosts"))
        .output()
        .unwrap();
    assert!(
        // A filter that matches nothing succeeds too.
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{}\n{}\nsshd: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
        std::fs::read_to_string(dir.join("sshd.log")).unwrap_or_default()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn client_side() {
    let Ok(task) = std::env::var(CHILD) else {
        return;
    };
    let mut task = task.splitn(3, ' ');
    let (port, user, known_hosts) = (
        task.next().unwrap().parse().unwrap(),
        task.next().unwrap(),
        task.next().unwrap(),
    );
    let hop = |name: &str, trust: Option<String>| Hop {
        target: Target {
            host: "127.0.0.1".into(),
            port,
            user: user.into(),
        },
        password: None,
        key: None,
        default_key: None,
        legacy: false,
        trust,
        id: None,
        user_known_hosts: None,
        cert: Cert::Off,
        kerberos: Some(Kerberos {
            realm: None,
            name: Some(name.into()),
            delegate: false,
            fallback: false,
        }),
    };
    let opts = Options {
        known_hosts: known_hosts.into(),
        use_agent: false,
        cols: 80,
        rows: 24,
        term: ssh::DEFAULT_TERM.into(),
        keepalive: None,
        timeout: Duration::from_secs(15),
        compression: false,
        forwards: Vec::new(),
        ask: None,
    };
    let first = ssh::connect(&[hop("server.test.local", None)], &opts).await;
    let Err(Error::UnknownHostKey { fingerprint, .. }) = first.map(|_| ()).map_err(|e| e.error)
    else {
        panic!("a first-use question");
    };
    let s = ssh::connect(
        &[hop("server.test.local", Some(fingerprint.clone()))],
        &opts,
    )
    .await
    .expect("the ticket logs in");
    assert_eq!(s.password_used, [false]);
    drop(s);
    let unknown = ssh::connect(&[hop("unknown.test.local", Some(fingerprint))], &opts).await;
    assert!(
        matches!(unknown.map(|_| ()).map_err(|e| e.error), Err(Error::Kerberos(n)) if n.starts_with("Kerberos: "))
    );
}
