//! A FIDO2 key in memory (for tests of this crate and the app): checks what a real one checks
//! about the PIN, and signs with a hash instead of a key pair.

use ciborium::Value;
use p256::ecdh::EphemeralSecret;
use p256::elliptic_curve::Generate;
use sha2::{Digest, Sha256};

use super::{
    CLIENT_PIN, Error, GET_ASSERTION, GET_INFO, GET_NEXT_ASSERTION, Key, MAKE_CREDENTIAL, byte,
    descriptor, encode, get, id, named, number, parse, pin, status,
};

pub struct Account {
    pub id: Vec<u8>,
    pub site: String,
    pub name: String,
    /// Kept on the key (found without a list from the site).
    pub resident: bool,
}

pub struct SimKey {
    pub pin: Option<String>,
    pub tries: u8,
    pub protocol: u8,
    pub scoped_tokens: bool,
    /// A fingerprint reader; `Some(false)`: it does not recognize the finger.
    pub finger: Option<bool>,
    pub max_list: u8,
    pub accounts: Vec<Account>,
    /// Never touched: waits until it is told to stop.
    pub untouched: bool,
    /// Every command it got, and those that needed a touch.
    pub commands: Vec<u8>,
    pub touches: u32,
    pub(super) secret: EphemeralSecret,
    /// The token, what it is for and the site.
    pub(super) token: Option<([u8; 32], u8, Option<String>)>,
    pub(super) next: Vec<Value>,
}

impl Default for SimKey {
    fn default() -> Self {
        SimKey {
            pin: Some("1234".into()),
            tries: 8,
            protocol: 2,
            scoped_tokens: true,
            finger: None,
            max_list: 8,
            accounts: Vec::new(),
            untouched: false,
            commands: Vec::new(),
            touches: 0,
            secret: EphemeralSecret::generate(),
            token: None,
            next: Vec::new(),
        }
    }
}

type Answer = Result<Vec<(Value, Value)>, u8>;

impl SimKey {
    pub fn with(site: &str, names: &[&str]) -> Self {
        let accounts = names.iter().map(|n| Account {
            id: Sha256::digest(n.as_bytes()).to_vec(),
            site: site.into(),
            name: (*n).into(),
            resident: true,
        });
        SimKey {
            accounts: accounts.collect(),
            ..SimKey::default()
        }
    }

    fn info(&self) -> Vec<(Value, Value)> {
        let mut options = vec![
            ("rk".into(), Value::Bool(true)),
            ("up".into(), Value::Bool(true)),
        ];
        if self.finger.is_some() {
            options.push(("uv".into(), Value::Bool(true)));
        }
        options.push(("clientPin".into(), Value::Bool(self.pin.is_some())));
        options.push(("pinUvAuthToken".into(), Value::Bool(self.scoped_tokens)));
        options.push(("makeCredUvNotRqd".into(), Value::Bool(true)));
        vec![
            (number(1), Value::Array(vec!["FIDO_2_0".into()])),
            (number(3), Value::Bytes(vec![7; 16])),
            (number(4), Value::Map(options)),
            (number(5), Value::from(1200)),
            (number(6), Value::Array(vec![number(self.protocol)])),
            (number(7), number(self.max_list)),
            (number(8), number(128)),
            (number(9), Value::Array(vec!["nfc".into(), "usb".into()])),
        ]
    }

    fn client_pin(&mut self, p: &Value) -> Answer {
        let sub = get(p, 2).and_then(byte);
        assert_eq!(get(p, 1).and_then(byte), Some(self.protocol));
        match sub {
            Some(1) => Ok(vec![(number(3), number(self.tries))]),
            Some(2) => {
                let public = pin::cose(&self.secret.public_key()).expect("own key");
                Ok(vec![(number(1), public)])
            }
            Some(sub @ (5 | 9)) => {
                assert_eq!(sub == 9, self.scoped_tokens);
                if self.tries == 0 {
                    return Err(status::PIN_BLOCKED);
                }
                let theirs = pin::public_key(get(p, 3).expect("their key")).expect("valid");
                let z = self.secret.diffie_hellman(&theirs);
                let shared =
                    pin::Shared::from_secret(self.protocol, z.raw_secret_bytes()).expect("keys");
                let hash = get(p, 6).and_then(Value::as_bytes).expect("hash");
                let hash = shared.decrypt(hash).expect("blocks");
                if self
                    .pin
                    .as_ref()
                    .is_none_or(|p| pin::hash(p)[..] != hash[..])
                {
                    self.tries -= 1;
                    self.secret = EphemeralSecret::generate();
                    return Err(status::PIN_INVALID);
                }
                self.tries = 8;
                let mut token = [0u8; 32];
                getrandom::fill(&mut token).expect("random");
                let site = get(p, 10).and_then(Value::as_text).map(str::to_string);
                self.token = Some((token, get(p, 9).and_then(byte).unwrap_or(3), site));
                let token = shared.encrypt(&token).expect("blocks");
                Ok(vec![(number(2), Value::Bytes(token))])
            }
            _ => Err(status::INVALID_PARAMETER),
        }
    }

    /// Whether the request proves a PIN; an invalid proof is refused.
    fn verified(&self, p: &Value, at: i8, hash: &[u8], need: u8, site: &str) -> Result<bool, u8> {
        let Some(proof) = get(p, at).and_then(Value::as_bytes) else {
            return Ok(false);
        };
        assert_eq!(get(p, at + 1).and_then(byte), Some(self.protocol));
        let (token, permissions, for_site) = self.token.as_ref().ok_or(0x33)?;
        let fits = permissions & need != 0 && for_site.as_deref().is_none_or(|s| s == site);
        if fits && *proof == pin::sign(self.protocol, token, hash) {
            Ok(true)
        } else {
            Err(0x33)
        }
    }

    fn finger(&self, options: Option<&Value>) -> Result<bool, u8> {
        match (named_bool(options, "uv"), self.finger) {
            (true, Some(true)) => Ok(true),
            (true, Some(false)) => Err(status::UV_INVALID),
            (true, None) => Err(0x2c),
            _ => Ok(false),
        }
    }

    fn touch(&mut self, stop: &dyn Fn() -> bool, touch: &mut dyn FnMut()) -> Result<(), Error> {
        touch();
        self.touches += 1;
        while self.untouched || stop() {
            if stop() {
                return Err(Error::Stopped);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(())
    }

    fn data(site: &str, verified: bool, present: bool) -> Value {
        let mut data = Sha256::digest(site.as_bytes()).to_vec();
        data.extend_from_slice(&[u8::from(present) | u8::from(verified) << 2, 0, 0, 0, 9]);
        Value::Bytes(data)
    }
}

fn named_bool(options: Option<&Value>, name: &str) -> bool {
    options.and_then(|o| named(o, name)?.as_bool()) == Some(true)
}

impl Key for SimKey {
    fn cbor(
        &mut self,
        command: &[u8],
        stop: &dyn Fn() -> bool,
        touch: &mut dyn FnMut(),
    ) -> Result<Vec<u8>, Error> {
        self.commands.push(command[0]);
        let p = parse(&command[1..]).unwrap_or(Value::Null);
        // A real key refuses a map whose keys are not in order.
        if let Some(m) = p.as_map() {
            assert!(m.is_sorted_by_key(|(k, _)| byte(k)), "keys in order");
        }
        let list = |k| -> Vec<Vec<u8>> {
            let l = get(&p, k).and_then(Value::as_array);
            l.map_or_else(Vec::new, |l| {
                l.iter().filter_map(|c| Some(id(c)?.to_vec())).collect()
            })
        };
        let answer = match command[0] {
            GET_INFO => Ok(self.info()),
            CLIENT_PIN => self.client_pin(&p),
            MAKE_CREDENTIAL => {
                let site = named(get(&p, 2).expect("site"), "id").and_then(Value::as_text);
                let site = site.expect("site").to_string();
                let hash = get(&p, 1).and_then(Value::as_bytes).expect("hash").clone();
                let excluded = list(5);
                assert!(excluded.len() <= usize::from(self.max_list));
                let verified = self
                    .verified(&p, 8, &hash, 1, &site)
                    .and_then(|v| Ok(v || self.finger(get(&p, 7))?));
                match verified {
                    Err(e) => Err(e),
                    Ok(verified) => {
                        self.touch(stop, touch)?;
                        let mine = |a: &Account| a.site == site && excluded.contains(&a.id);
                        if self.accounts.iter().any(mine) {
                            Err(status::EXCLUDED)
                        } else {
                            let user = get(&p, 3).expect("user");
                            let name = named(user, "name").and_then(Value::as_text);
                            self.accounts.push(Account {
                                id: hash.clone(),
                                site: site.clone(),
                                name: name.unwrap_or_default().into(),
                                resident: named_bool(get(&p, 7), "rk"),
                            });
                            Ok(vec![
                                (number(1), "packed".into()),
                                (number(2), SimKey::data(&site, verified, true)),
                                (number(3), Value::Map(Vec::new())),
                            ])
                        }
                    }
                }
            }
            GET_ASSERTION => {
                let site = get(&p, 1)
                    .and_then(Value::as_text)
                    .expect("site")
                    .to_string();
                let hash = get(&p, 2).and_then(Value::as_bytes).expect("hash").clone();
                let allowed = list(3);
                assert!(allowed.len() <= usize::from(self.max_list));
                let present =
                    get(&p, 5).is_none_or(|o| named(o, "up") != Some(&Value::Bool(false)));
                let verified = self
                    .verified(&p, 6, &hash, 2, &site)
                    .and_then(|v| Ok(v || self.finger(get(&p, 5))?));
                match verified {
                    Err(e) => Err(e),
                    Ok(verified) => {
                        if present {
                            self.touch(stop, touch)?;
                        }
                        let mut found: Vec<Value> = self
                            .accounts
                            .iter()
                            .filter(|a| a.site == site)
                            .filter(|a| match &allowed[..] {
                                [] => a.resident,
                                l => l.contains(&a.id),
                            })
                            .map(|a| {
                                let data = SimKey::data(&site, verified, present);
                                let signed = [data.as_bytes().expect("bytes"), &hash[..]].concat();
                                let mut user =
                                    vec![("id".into(), Value::Bytes(a.name.clone().into()))];
                                if verified {
                                    user.push(("name".into(), a.name.as_str().into()));
                                }
                                let mut out = Vec::new();
                                // Allowed to leave it out when the list had one.
                                if allowed.len() != 1 {
                                    out.push((number(1), descriptor(&a.id)));
                                }
                                out.push((number(2), data));
                                let signature = Sha256::digest(signed).to_vec();
                                out.push((number(3), Value::Bytes(signature)));
                                out.push((number(4), Value::Map(user)));
                                Value::Map(out)
                            })
                            .collect();
                        // With a list, the key picks one by itself.
                        if !allowed.is_empty() {
                            found.truncate(1);
                        }
                        if found.is_empty() {
                            Err(status::NO_CREDENTIALS)
                        } else {
                            let count = found.len();
                            let mut first = found.remove(0).into_map().expect("map");
                            if count > 1 {
                                first.push((number(5), Value::from(count as u64)));
                            }
                            self.next = found;
                            Ok(first)
                        }
                    }
                }
            }
            GET_NEXT_ASSERTION if !self.next.is_empty() => {
                Ok(self.next.remove(0).into_map().expect("map"))
            }
            _ => Err(0x01),
        };
        match answer {
            Ok(map) => encode(0, Some(map)),
            Err(code) => Ok(vec![code]),
        }
    }
}
