//! Kerberos sign-in with the ticket the user already has: the client side of a GSS-API context
//! (`gssapi-with-mic` in SSH). The system's library does the cryptography: MIT `libgssapi_krb5`
//! on Linux and `GSS.framework` on macOS, both loaded at run time, and SSPI on Windows.
//! The calls block (they may ask a KDC): keep them off async threads.

#[cfg_attr(windows, path = "sspi.rs")]
#[cfg_attr(not(windows), path = "gssapi.rs")]
mod native;

use lang::trs;

/// The Kerberos 5 mechanism, DER encoded: the only one offered, and the one the server's choice
/// has to be.
pub const KRB5_OID_DER: &[u8] = &[
    0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 0x01, 0x02, 0x02,
];

/// Longest token taken from a server or sent to it.
const MAX_TOKEN: usize = 64 * 1024;

/// What the system said.
#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// One sign-in to one server.
pub struct Context {
    native: native::Context,
    done: bool,
}

impl Context {
    /// `service` is `host@name`. With a `realm` the server is `host/name@realm`, without one the
    /// system finds the realm from the name. `delegate` hands the ticket on to the server.
    pub fn new(service: &str, realm: Option<&str>, delegate: bool) -> Result<Self, Error> {
        let part = |s: &str| !s.is_empty() && !s.contains(['@', '/', '\\', '\0']);
        let (class, name) = service
            .split_once('@')
            .filter(|(class, name)| part(class) && part(name) && realm.is_none_or(part))
            .ok_or_else(|| {
                Error(trs!("zła nazwa usługi Kerberos", "bad Kerberos service name").into())
            })?;
        Ok(Self {
            native: native::Context::new(class, name, realm, delegate)?,
            done: false,
        })
    }

    /// The token to send (may be empty once done) and whether the context is complete.
    /// The first call takes an empty `token`, the later ones what the server answered.
    pub fn step(&mut self, token: &[u8]) -> Result<(Vec<u8>, bool), Error> {
        if self.done || token.len() > MAX_TOKEN {
            return Err(Error(bad_answer().into()));
        }
        let (out, done) = self.native.step(token)?;
        if out.len() > MAX_TOKEN {
            return Err(Error(bad_answer().into()));
        }
        self.done = done;
        Ok((out, done))
    }

    /// Signs `data` with the key of the completed context.
    pub fn mic(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.done {
            return Err(Error(bad_answer().into()));
        }
        self.native.mic(data)
    }
}

fn bad_answer() -> &'static str {
    trs!(
        "nieoczekiwana odpowiedź serwera (Kerberos)",
        "unexpected answer from the server (Kerberos)"
    )
}

/// The server did not prove who it is, or messages cannot be signed.
fn too_weak() -> Error {
    Error(
        trs!(
            "serwer nie potwierdził tożsamości (Kerberos)",
            "the server did not prove its identity (Kerberos)"
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On every system: an error, not a crash, without a ticket or with no such server.
    #[test]
    fn no_way_to_the_server_is_an_error() {
        for realm in [None, Some("NOWHERE.INVALID")] {
            let result = Context::new("host@server.nowhere.invalid", realm, false)
                .and_then(|mut c| c.step(&[]));
            let error = result.expect_err("no ticket for this server");
            assert!(!error.0.is_empty());
        }
    }

    #[test]
    fn only_a_service_at_a_name() {
        for bad in ["server", "@server", "host@", "host@a/b", "host@a@b"] {
            assert!(Context::new(bad, None, false).is_err(), "{bad}");
        }
        assert!(Context::new("host@server", Some("A@B"), false).is_err());
    }
}
