//! mRemoteNG connection files (`confCons.xml`, format up to 2.8).
//!
//! Passwords, as mRemoteNG writes them (its `AeadCryptographyProvider` and
//! `LegacyRijndaelCryptographyProvider`):
//! - from format 2.6: `EncryptionEngine="AES" BlockCipherMode="GCM"`; each value is
//!   base64(salt 16 | nonce 16 | ciphertext | tag 16), AES-256-GCM with a 16-byte nonce and
//!   the salt as associated data, key = PBKDF2-HMAC-SHA1(password, salt, `KdfIterations`),
//!   the password as the low byte of each character (BouncyCastle `Pkcs5PasswordToBytes`);
//!   `FullFileEncryption="true"` puts the whole node list, encrypted, as the root's text;
//! - before 2.6: base64(iv 16 | ciphertext), AES-128-CBC, PKCS7, key = MD5(UTF-8 password).
//!
//! The file password is mRemoteNG's default unless the user set one; it is right when the
//! root's `Protected` value decrypts. Other engines (Serpent, Twofish) and modes are not read:
//! hosts then come without passwords. Inheritance (`Inherit*="true"`) is resolved here, from
//! the folders' own values, so the imported hosts carry what they used.

use aes_gcm::AesGcm;
use aes_gcm::aead::consts::U16;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::aes::{Aes128, Aes256};
use base64::Engine as _;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use model::Protocol;
use zeroize::Zeroizing;

use super::{
    Host, Item, ItemKind, MAX_ITEMS, MAX_LEVELS, Parsed, Passwords, Skipped, bad_address, bad_name,
    clean_name, clean_user, crowded_xml, skip_into,
};

/// mRemoteNG's password when the user set none.
const DEFAULT_PASSWORD: &str = "mR3m";
const MAX_CONF_VERSION: f64 = 2.8;
/// PBKDF2 rounds per value, and for the whole file (a hostile file must not hang the import).
const MAX_ITERATIONS: u32 = 100_000;
const KDF_BUDGET: u64 = 20_000_000;
const MAX_XML_NODES: u32 = 500_000;

#[derive(Clone, Copy)]
enum Crypto {
    Gcm { iterations: u32 },
    Cbc,
    Unsupported,
}

struct Decryptor<'a> {
    crypto: Crypto,
    password: &'a str,
    /// PBKDF2 rounds left.
    budget: u64,
    /// Ran out of `budget`: later values were not tried (said once, not as bad passwords).
    spent: bool,
    /// The file password is right (or the file has none): only then are hosts' passwords
    /// tried, each costing a key derivation.
    usable: bool,
}

impl Decryptor<'_> {
    fn decrypt(&mut self, b64: &str) -> Option<Zeroizing<String>> {
        let clean: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
        let data = Zeroizing::new(
            base64::engine::general_purpose::STANDARD
                .decode(clean)
                .ok()?,
        );
        match self.crypto {
            Crypto::Gcm { iterations } => {
                if data.len() < 16 + 16 + 16 {
                    return None;
                }
                let Some(left) = self.budget.checked_sub(u64::from(iterations)) else {
                    self.spent = true;
                    return None;
                };
                self.budget = left;
                let (salt, rest) = data.split_at(16);
                let (nonce, ct) = rest.split_at(16);
                let pw: Zeroizing<Vec<u8>> =
                    Zeroizing::new(self.password.chars().map(|c| c as u32 as u8).collect());
                let mut key = Zeroizing::new([0u8; 32]);
                pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&pw, salt, iterations, key.as_mut());
                let cipher = AesGcm::<Aes256, U16>::new_from_slice(key.as_ref()).ok()?;
                let plain = cipher
                    .decrypt(nonce.try_into().ok()?, Payload { msg: ct, aad: salt })
                    .ok()?;
                // Not text: the bytes are wiped all the same.
                String::from_utf8(plain)
                    .map_err(|e| zeroize::Zeroize::zeroize(&mut e.into_bytes()))
                    .ok()
                    .map(Zeroizing::new)
            }
            Crypto::Cbc => {
                if data.len() < 32 || data.len() % 16 != 0 {
                    return None;
                }
                let key = Zeroizing::new(md5::compute(self.password.as_bytes()).0);
                let (iv, ct) = data.split_at(16);
                let mut buf = Zeroizing::new(ct.to_vec());
                let plain = cbc::Decryptor::<Aes128>::new_from_slices(key.as_ref(), iv)
                    .ok()?
                    .decrypt_padded::<Pkcs7>(&mut buf)
                    .ok()?;
                std::str::from_utf8(plain)
                    .ok()
                    .map(|s| Zeroizing::new(s.to_string()))
            }
            Crypto::Unsupported => None,
        }
    }
}

/// What a node gives its children for `Inherit*`.
#[derive(Default, Clone)]
struct Inherited {
    protocol: Option<Protocol>,
    port: Option<u16>,
    user: String,
    domain: String,
    password: Option<Zeroizing<String>>,
}

/// A value as it is kept for the hosts below: every one of them copies and checks it, so an
/// over-long one becomes a single character `clean_user` refuses all the same.
fn clip(v: &str, max: usize) -> &str {
    if v.chars().nth(max).is_some() {
        "\u{1}"
    } else {
        v
    }
}

fn protocol(name: &str) -> Result<Protocol, String> {
    match name {
        "RDP" => Ok(Protocol::Rdp),
        "SSH2" => Ok(Protocol::Ssh),
        "Telnet" => Ok(Protocol::Telnet),
        "SSH1" => Err(trs!("SSH1 nie jest obsługiwany", "SSH1 is not supported").into()),
        other => Err(tr!(
            "protokół {other} nie jest obsługiwany",
            "protocol {other} is not supported"
        )),
    }
}

pub(crate) fn parse(bytes: &[u8], password: Option<&str>) -> Result<Parsed, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| trs!("Plik nie jest w UTF-8.", "The file is not in UTF-8.").to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let options = || roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_XML_NODES,
        entity_resolver: None,
    };
    if crowded_xml(text) {
        return Err(trs!(
            "Element XML ma za dużo atrybutów.",
            "An XML element has too many attributes."
        )
        .into());
    }
    let xml = roxmltree::Document::parse_with_options(text, options()).map_err(|e| {
        tr!(
            "To nie jest plik połączeń mRemoteNG (XML): {e}",
            "This is not an mRemoteNG connections file (XML): {e}"
        )
    })?;
    let root = xml.root_element();
    if root.tag_name().name() != "Connections" {
        return Err(trs!(
            "To nie jest plik połączeń mRemoteNG (brak elementu Connections).",
            "This is not an mRemoteNG connections file (no Connections element)."
        )
        .into());
    }
    let version: f64 = root
        .attribute("ConfVersion")
        .and_then(|v| v.replace(',', ".").parse().ok())
        .unwrap_or(0.0);
    if version > MAX_CONF_VERSION {
        return Err(tr!(
            "Plik jest w nowszym formacie mRemoteNG ({version}), niż ten program zna (do {MAX_CONF_VERSION}).",
            "The file is in a newer mRemoteNG format ({version}) than this program knows (up to {MAX_CONF_VERSION})."
        ));
    }
    let crypto = if version >= 2.6 {
        let iterations = root
            .attribute("KdfIterations")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(1000);
        match (
            root.attribute("EncryptionEngine"),
            root.attribute("BlockCipherMode"),
        ) {
            (Some("AES") | None, Some("GCM") | None)
                if (1000..=MAX_ITERATIONS).contains(&iterations) =>
            {
                Crypto::Gcm { iterations }
            }
            _ => Crypto::Unsupported,
        }
    } else {
        Crypto::Cbc
    };
    let mut d = Decryptor {
        crypto,
        password: password.unwrap_or(DEFAULT_PASSWORD),
        budget: KDF_BUDGET,
        spent: false,
        usable: true,
    };
    let passwords = match (crypto, root.attribute("Protected")) {
        (Crypto::Unsupported, _) => Passwords::Unsupported,
        (_, Some(p)) if d.decrypt(p).is_some() => Passwords::Read,
        (_, Some(_)) if password.is_none() => Passwords::NeedPassword,
        (_, Some(_)) => Passwords::WrongPassword,
        (_, None) => Passwords::Read,
    };
    d.usable = passwords == Passwords::Read;
    let full = version >= 2.6
        && root
            .attribute("FullFileEncryption")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let (mut skipped, mut count) = (Vec::new(), 0);
    let items = if !full {
        nodes(
            root,
            &Inherited::default(),
            0,
            &mut d,
            &mut skipped,
            &mut count,
        )
    } else if passwords == Passwords::Unsupported {
        return Err(trs!(
            "Plik jest cały zaszyfrowany w sposób, którego ten program nie zna.",
            "The whole file is encrypted in a way this program does not know."
        )
        .into());
    } else if passwords != Passwords::Read {
        // The hosts themselves are encrypted: nothing to show without the password.
        Vec::new()
    } else {
        let inner = d.decrypt(root.text().unwrap_or("")).ok_or(trs!(
            "Nie udało się odszyfrować zawartości pliku.",
            "Could not decrypt the file's contents."
        ))?;
        let wrapped = Zeroizing::new(format!("<r>{}</r>", inner.as_str()));
        if crowded_xml(&wrapped) {
            return Err(trs!(
                "Element XML ma za dużo atrybutów.",
                "An XML element has too many attributes."
            )
            .into());
        }
        let inner = roxmltree::Document::parse_with_options(&wrapped, options()).map_err(|e| {
            tr!(
                "Odszyfrowana zawartość nie jest poprawnym XML: {e}",
                "The decrypted contents are not valid XML: {e}"
            )
        })?;
        nodes(
            inner.root_element(),
            &Inherited::default(),
            0,
            &mut d,
            &mut skipped,
            &mut count,
        )
    };
    if d.spent {
        skip_into(
            &mut skipped,
            trs!("Hasła", "Passwords"),
            tr!(
                "za dużo haseł przy KdfIterations={}: kolejne hosty bez haseł",
                "too many passwords at KdfIterations={}: later hosts without passwords",
                match d.crypto {
                    Crypto::Gcm { iterations } => iterations,
                    _ => 0,
                }
            ),
        );
    }
    Ok(Parsed {
        items,
        skipped,
        passwords,
    })
}

fn nodes(
    parent: roxmltree::Node,
    up: &Inherited,
    level: usize,
    d: &mut Decryptor,
    skipped: &mut Vec<Skipped>,
    count: &mut usize,
) -> Vec<Item> {
    let skip = |list: &mut Vec<Skipped>, name: &str, why: String| skip_into(list, name, why);
    let mut items = Vec::new();
    for n in parent.children().filter(|n| n.has_tag_name("Node")) {
        let raw_name = n.attribute("Name").unwrap_or("");
        if *count >= MAX_ITEMS {
            skip(
                skipped,
                raw_name,
                tr!(
                    "więcej niż {MAX_ITEMS} elementów",
                    "more than {MAX_ITEMS} items"
                ),
            );
            continue;
        }
        let Some(name) = clean_name(raw_name) else {
            skip(skipped, raw_name, bad_name().into());
            continue;
        };
        let inherit = |what: &str| {
            n.attribute(format!("Inherit{what}").as_str())
                .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        };
        let own_protocol = n.attribute("Protocol").map(protocol);
        let mut here = Inherited {
            protocol: if inherit("Protocol") {
                up.protocol
            } else {
                own_protocol.clone().and_then(Result::ok)
            },
            port: if inherit("Port") {
                up.port
            } else {
                n.attribute("Port")
                    .and_then(|p| p.parse().ok())
                    .filter(|p| *p > 0)
            },
            user: if inherit("Username") {
                up.user.clone()
            } else {
                clip(
                    n.attribute("Username").unwrap_or("").trim(),
                    model::MAX_USERNAME_CHARS,
                )
                .into()
            },
            domain: if inherit("Domain") {
                up.domain.clone()
            } else {
                clip(
                    n.attribute("Domain").unwrap_or("").trim(),
                    model::MAX_USERNAME_CHARS,
                )
                .into()
            },
            password: None,
        };
        let mut bad_password = false;
        here.password = if inherit("Password") {
            up.password.clone()
        } else {
            match n.attribute("Password").filter(|p| !p.is_empty()) {
                None => None,
                Some(_) if !matches!(d.crypto, Crypto::Gcm { .. } | Crypto::Cbc) => None,
                // Wrong or unknown file password: nothing to try (the user is asked anyway).
                Some(_) if !d.usable => None,
                Some(p) => {
                    let plain = d.decrypt(p);
                    bad_password = plain.is_none() && !d.spent;
                    // One character over the limit is enough to be refused below, per host.
                    plain.filter(|p| !p.is_empty()).map(|mut p| {
                        if let Some((at, _)) = p
                            .char_indices()
                            .nth(crate::store::MAX_HOST_PASSWORD_CHARS + 1)
                        {
                            p.truncate(at);
                        }
                        p
                    })
                }
            }
        };
        let notes = model::cut(
            model::clean_text(n.attribute("Descr").unwrap_or("")),
            model::MAX_NOTES,
        );
        *count += 1;
        if n.attribute("Type").is_some_and(|t| t == "Container") {
            let children = if level + 1 >= MAX_LEVELS {
                skip(
                    skipped,
                    &name,
                    tr!(
                        "folder głębiej niż {MAX_LEVELS} poziomów: pominięty z zawartością",
                        "folder deeper than {MAX_LEVELS} levels: skipped with its contents"
                    ),
                );
                continue;
            } else {
                nodes(n, &here, level + 1, d, skipped, count)
            };
            items.push(Item {
                name,
                notes,
                kind: ItemKind::Folder(children),
            });
            continue;
        }
        let protocol = match (inherit("Protocol"), here.protocol, own_protocol) {
            (_, Some(p), _) => p,
            (false, None, Some(Err(why))) => {
                skip(skipped, &name, why);
                continue;
            }
            _ => {
                skip(skipped, &name, trs!("brak protokołu", "no protocol").into());
                continue;
            }
        };
        let address = n.attribute("Hostname").unwrap_or("").trim();
        let Ok(address) = model::check_address(address).map(str::to_string) else {
            skip(skipped, &name, bad_address(address));
            continue;
        };
        let user = match (protocol, here.user.trim(), here.domain.trim()) {
            (_, "", _) => String::new(),
            (Protocol::Rdp, u, dom) if !dom.is_empty() && !u.contains('\\') && !u.contains('@') => {
                format!("{dom}\\{u}")
            }
            (_, u, _) => u.to_string(),
        };
        let user = match clean_user(&user) {
            Ok(u) => u,
            Err(why) => {
                skip(skipped, &name, why.into());
                None
            }
        };
        if bad_password {
            skip(
                skipped,
                &name,
                trs!(
                    "hasła nie udało się odszyfrować: host bez hasła",
                    "the password could not be decrypted: host without a password"
                )
                .into(),
            );
        }
        // The editor's limit for host passwords applies to imported ones too.
        let password = here.password.filter(|p| {
            let fits = p.chars().count() <= crate::store::MAX_HOST_PASSWORD_CHARS;
            if !fits {
                skip_into(
                    skipped,
                    &name,
                    trs!(
                        "hasło dłuższe niż 1024 znaki: host bez hasła",
                        "password longer than 1024 characters: host without a password"
                    ),
                );
            }
            fits
        });
        items.push(Item {
            name,
            notes,
            kind: ItemKind::Host(Box::new(Host {
                address,
                protocol: Some(protocol),
                port: here.port.filter(|p| *p != protocol.default_port()),
                user,
                password,
                ssh_key: None,
                jump: None,
                forwards: None,
            })),
        });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    const GCM: &[u8] = include_bytes!("fixtures/gcm-default.xml");
    const FULL: &[u8] = include_bytes!("fixtures/gcm-full-custom.xml");
    const CBC: &[u8] = include_bytes!("fixtures/cbc-legacy.xml");

    fn find<'a>(items: &'a [Item], name: &str) -> Option<&'a Item> {
        items.iter().find_map(|i| match &i.kind {
            _ if i.name == name => Some(i),
            ItemKind::Folder(c) => find(c, name),
            ItemKind::Host(_) => None,
        })
    }

    fn host<'a>(items: &'a [Item], name: &str) -> &'a Host {
        match &find(items, name).unwrap().kind {
            ItemKind::Host(h) => h,
            ItemKind::Folder(_) => panic!("folder"),
        }
    }

    #[test]
    fn a_default_gcm_file_comes_with_passwords_and_inheritance() {
        let p = parse(GCM, None).unwrap();
        assert_eq!(p.passwords, Passwords::Read);
        let win = host(&p.items, "win01");
        assert_eq!(win.address, "win01.corp");
        assert_eq!(win.protocol, Some(Protocol::Rdp));
        assert_eq!(win.port, None, "3389 is RDP's default");
        assert_eq!(
            win.user.as_deref(),
            Some("CORP\\admin"),
            "inherited user and domain"
        );
        assert_eq!(
            win.password.as_deref().map(String::as_str),
            Some("Haslo-Folderu1")
        );
        assert_eq!(
            find(&p.items, "win01").unwrap().notes,
            "Serwer plików\npiętro 2"
        );
        let aix = host(&p.items, "aix01");
        assert_eq!(
            (aix.protocol, aix.user.as_deref()),
            (Some(Protocol::Telnet), Some("root"))
        );
        assert_eq!(
            aix.password.as_deref().map(String::as_str),
            Some("aix-pass")
        );
        let web = host(&p.items, "web01");
        assert_eq!(
            (web.port, web.user.as_deref()),
            (Some(2222), Some("deploy")),
            "no domain for SSH"
        );
        assert_eq!(
            host(&p.items, "router")
                .password
                .as_deref()
                .map(String::as_str),
            Some("r0uter")
        );
        let why: Vec<_> = p
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.name, s.why))
            .collect();
        assert!(
            why.iter().any(|w| w.starts_with("vnc01: protokół VNC")),
            "{why:?}"
        );
        assert!(
            why.iter().any(|w| w.starts_with("zly: niepoprawny")),
            "{why:?}"
        );
    }

    #[test]
    fn a_wrong_or_missing_file_password_is_told_apart() {
        let p = parse(FULL, None).unwrap();
        assert_eq!(p.passwords, Passwords::NeedPassword);
        assert!(p.items.is_empty(), "the hosts are encrypted too");
        assert_eq!(
            parse(FULL, Some("zle")).unwrap().passwords,
            Passwords::WrongPassword
        );
        let p = parse(FULL, Some("Tajne-haslo-9")).unwrap();
        assert_eq!(p.passwords, Passwords::Read);
        let db = host(&p.items, "db01");
        assert_eq!(db.password.as_deref().map(String::as_str), Some("db-pass"));
        // Not fully encrypted, wrong password: hosts come, passwords do not.
        let p = parse(GCM, Some("zle")).unwrap();
        assert_eq!(p.passwords, Passwords::WrongPassword);
        assert!(host(&p.items, "router").password.is_none());
    }

    #[test]
    fn legacy_cbc_files_are_read() {
        let p = parse(CBC, None).unwrap();
        assert_eq!(p.passwords, Passwords::Read);
        let h = host(&p.items, "old-rdp");
        assert_eq!((h.port, h.user.as_deref()), (Some(3390), Some("adm")));
        assert_eq!(
            h.password.as_deref().map(String::as_str),
            Some("stare-haslo")
        );
    }

    #[test]
    fn hostile_files_are_refused_or_trimmed() {
        let dtd = br#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY a "aaaa">]><Connections ConfVersion="2.8"/>"#;
        assert!(parse(dtd, None).is_err(), "no DTD, no entity expansion");
        assert!(parse(b"<html/>", None).is_err());
        assert!(parse(br#"<Connections ConfVersion="9.0"/>"#, None).is_err());
        let costly = br#"<Connections ConfVersion="2.8" KdfIterations="100000000" Protected="x"/>"#;
        assert_eq!(
            parse(costly, None).unwrap().passwords,
            Passwords::Unsupported
        );
        let deep = format!(
            r#"<Connections ConfVersion="2.8">{}{}</Connections>"#,
            r#"<Node Name="f" Type="Container">"#.repeat(40),
            "</Node>".repeat(40)
        );
        let p = parse(deep.as_bytes(), None).unwrap();
        assert!(p.skipped.iter().any(|s| s.why.contains("głębiej")));
    }

    #[test]
    fn an_over_long_inherited_value_is_refused_without_being_carried() {
        let long = "u".repeat(100_000);
        let xml = format!(
            r#"<Connections ConfVersion="2.6"><Node Type="Container" Name="f" Username="{long}" Domain="d" Protocol="RDP"><Node Type="Connection" Name="h" Hostname="10.0.0.1" InheritUsername="true" InheritProtocol="true"/></Node></Connections>"#
        );
        let p = parse(xml.as_bytes(), None).unwrap();
        assert_eq!(host(&p.items, "h").user, None);
        assert!(p.skipped.iter().any(|s| s.name == "h"));
    }

    #[test]
    fn an_element_with_very_many_attributes_is_refused() {
        let attributes: String = (0..2001).map(|i| format!(" a{i}=\"\"")).collect();
        let xml = format!("<Connections{attributes}/>");
        assert!(crowded_xml(&xml));
        assert!(parse(xml.as_bytes(), None).is_err());
        // Text with many `=` is no attribute.
        assert!(!crowded_xml(&format!("<a b=\"{}\"/>", "=".repeat(5000))));
    }
}
