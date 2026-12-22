//! `gssapi-with-mic` against a real sshd and a local KDC. Skipped without them.

#![cfg(target_os = "linux")]

#[path = "common/kdc.rs"]
mod kdc;

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Arc;

use kdc::{Kdc, PASSWORD, Running};
use russh::client::{self, AuthResult};
use russh::{ChannelMsg, GssapiAuthenticator, GssapiError, GssapiStep};

const SERVICE: &str = "host@server.test.local";
const CHILD: &str = "MUGS_GSS_CHILD";

/// Sets the servers up, then runs `client_side` in a process with their `KRB5_CONFIG` and ticket
/// cache: the library reads them from the environment only.
#[test]
fn signs_in_to_sshd() {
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
        .args(["-f", "-c", &cache, &user])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(kinit.stdin.take().unwrap(), "{PASSWORD}").unwrap();
    assert!(kinit.wait().unwrap().success());

    for (cache, mode) in [(cache, "ticket"), (format!("FILE:{at}/nothing"), "none")] {
        let out = Kdc::env(&mut Command::new(std::env::current_exe().unwrap()), dir)
            .args(["client_side", "--exact", "--nocapture"])
            .env("KRB5CCNAME", cache)
            .env(CHILD, format!("{mode} {port} {user}"))
            .output()
            .unwrap();
        assert!(
            // A filter that matches nothing succeeds too.
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{mode}: {}\n{}\nsshd: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            std::fs::read_to_string(dir.join("sshd.log")).unwrap_or_default()
        );
    }
}

struct Trust;

impl client::Handler for Trust {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        _: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, russh::Error> {
        Ok(true)
    }
}

struct Gss {
    context: gss::Context,
    failed: Option<String>,
}

#[derive(Debug)]
struct Failed;

impl From<russh::SendError> for Failed {
    fn from(_: russh::SendError) -> Self {
        Failed
    }
}

impl GssapiAuthenticator for Gss {
    type Error = Failed;
    async fn gssapi_step(
        &mut self,
        mechanism: Option<Vec<u8>>,
        token: Option<Vec<u8>>,
        mic_data: Vec<u8>,
    ) -> Result<GssapiStep, Failed> {
        assert!(mechanism.is_none_or(|m| m == gss::KRB5_OID_DER));
        let step = self.context.step(token.as_deref().unwrap_or_default());
        let (token, done) = step.map_err(|e| {
            self.failed = Some(e.0);
            Failed
        })?;
        if !done {
            return Ok(GssapiStep::Continue { token });
        }
        Ok(GssapiStep::Complete {
            token: (!token.is_empty()).then_some(token),
            mic: Some(self.context.mic(&mic_data).map_err(|_| Failed)?),
        })
    }
    async fn gssapi_error(&mut self, _: GssapiError) {}
}

async fn sign_in(
    port: u16,
    user: &str,
    service: &str,
    realm: Option<&str>,
    delegate: bool,
) -> (client::Handle<Trust>, Result<bool, Option<String>>) {
    let mut handle = client::connect(Arc::default(), ("127.0.0.1", port), Trust)
        .await
        .unwrap();
    let mut gss = Gss {
        context: gss::Context::new(service, realm, delegate).unwrap(),
        failed: None,
    };
    let result = handle
        .authenticate_gssapi_with_mic(user, vec![gss::KRB5_OID_DER.to_vec()], &mut gss)
        .await;
    let result = match result {
        Ok(AuthResult::Success) => Ok(true),
        Ok(_) => Ok(false),
        Err(_) => Err(gss.failed),
    };
    (handle, result)
}

/// The server's ticket cache as a command there sees it.
async fn delegated(handle: &client::Handle<Trust>) -> String {
    let mut channel = handle.channel_open_session().await.unwrap();
    channel
        .exec(true, "test -n \"$KRB5CCNAME\" && klist")
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(message) = channel.wait().await {
        if let ChannelMsg::Data { data } = message {
            out.extend_from_slice(&data);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn client_side() {
    let Ok(task) = std::env::var(CHILD) else {
        return;
    };
    let mut task = task.split(' ');
    let (mode, port, user) = (
        task.next().unwrap(),
        task.next().unwrap().parse().unwrap(),
        task.next().unwrap(),
    );
    if mode == "ticket" {
        for realm in [None, Some(kdc::REALM)] {
            let (handle, result) = sign_in(port, user, SERVICE, realm, false).await;
            assert_eq!(result, Ok(true), "realm {realm:?}");
            assert!(
                !delegated(&handle).await.contains("krbtgt/"),
                "not handed on"
            );
        }
        let (handle, result) = sign_in(port, user, SERVICE, None, true).await;
        assert_eq!(result, Ok(true));
        let cache = delegated(&handle).await;
        assert!(cache.contains("krbtgt/"), "delegation: {cache}");
    }
    // No ticket, or a server the KDC does not know: the system's words, and the connection is
    // still good for the next method.
    let service = if mode == "ticket" {
        "host@unknown.test.local"
    } else {
        SERVICE
    };
    let (mut handle, result) = sign_in(port, user, service, None, false).await;
    let Err(Some(why)) = result else {
        panic!("{mode}: {result:?}");
    };
    println!("{mode}: {why}");
    let next = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        handle.authenticate_none(user),
    )
    .await;
    assert!(
        matches!(next, Ok(Ok(AuthResult::Failure { .. }))),
        "{next:?}"
    );
}
