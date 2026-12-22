// A local MIT KDC for tests (realm TEST.LOCAL, 127.0.0.1), without root or a domain.
// Also included by crates/rdp. Paths may have spaces: the tools run inside the folder.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub const REALM: &str = "TEST.LOCAL";
pub const PASSWORD: &str = "Test-password-1";

/// Stops the server it holds.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A program on the PATH or among the servers; `None` skips the test, or fails it where
/// `MUGS_REQUIRE_KDC` is set (CI).
pub fn tool(name: &str) -> Option<PathBuf> {
    let found = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .chain(["/usr/sbin", "/usr/local/sbin"])
        .map(|dir| Path::new(dir).join(name))
        .find(|path| path.is_file());
    assert!(
        found.is_some() || std::env::var_os("MUGS_REQUIRE_KDC").is_none(),
        "{name} is missing"
    );
    found
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub struct Kdc {
    /// Read by crates/rdp.
    #[allow(dead_code)]
    pub port: u16,
    _kdc: Running,
}

impl Kdc {
    /// In `dir`: users get [`PASSWORD`], services a random key, written to `keytab`.
    pub fn start(dir: &Path, users: &[&str], services: &[&str]) -> Option<Self> {
        let (create, admin, serve) = (tool("kdb5_util")?, tool("kadmin.local")?, tool("krb5kdc")?);
        let port = free_port();
        let at = dir.display();
        std::fs::write(
            dir.join("krb5.conf"),
            format!(
                "[libdefaults]\n default_realm = {REALM}\n qualify_shortname = \"\"\n \
                 default_keytab_name = FILE:{at}/keytab\n dns_lookup_kdc = false\n \
                 dns_lookup_realm = false\n rdns = false\n dns_canonicalize_hostname = false\n \
                 forwardable = true\n\
                 [realms]\n {REALM} = {{\n  kdc = 127.0.0.1:{port}\n }}\n\
                 [domain_realm]\n .test.local = {REALM}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("kdc.conf"),
            format!(
                "[kdcdefaults]\n kdc_listen = \"\"\n kdc_tcp_listen = 127.0.0.1:{port}\n\
                 [realms]\n {REALM} = {{\n  database_name = {at}/principal\n  \
                 key_stash_file = {at}/stash\n  acl_file = {at}/acl\n }}\n\
                 [logging]\n kdc = FILE:{at}/kdc.log\n"
            ),
        )
        .unwrap();
        let run = |program: &Path, args: &[&str]| {
            let out = Self::env(Command::new(program).args(args), dir)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}: {}",
                program.display(),
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&create, &["create", "-s", "-r", REALM, "-P", "master"]);
        for user in users {
            run(
                &admin,
                &[
                    "-r",
                    REALM,
                    "-q",
                    &format!("addprinc -pw {PASSWORD} {user}"),
                ],
            );
        }
        for service in services {
            run(
                &admin,
                &["-r", REALM, "-q", &format!("addprinc -randkey {service}")],
            );
            run(
                &admin,
                &["-r", REALM, "-q", &format!("ktadd -k keytab {service}")],
            );
        }
        let kdc = Running(
            Self::env(&mut Command::new(serve), dir)
                .arg("-n")
                .current_dir(dir)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_for(port);
        Some(Self { port, _kdc: kdc })
    }

    /// Points a program at this KDC's files.
    pub fn env<'a>(command: &'a mut Command, dir: &Path) -> &'a mut Command {
        command
            .env("KRB5_CONFIG", dir.join("krb5.conf"))
            .env("KRB5_KDC_PROFILE", dir.join("kdc.conf"))
    }
}

pub fn wait_for(port: u16) {
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("nothing listens on port {port}");
}
