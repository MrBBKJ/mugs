// Test fixtures for the mRemoteNG import, made with Node's OpenSSL (not our decryptor).
// Layout from mRemoteNG's AeadCryptographyProvider / LegacyRijndaelCryptographyProvider:
// GCM: base64(salt16 | nonce16 | ciphertext | tag16), PBKDF2-HMAC-SHA1(low bytes of the
// password chars, salt, KdfIterations) -> 32-byte key, AAD = salt. CBC: base64(iv16 | ct),
// key = MD5(UTF-8 password), AES-128, PKCS7.
const crypto = require('crypto');
const fs = require('fs');
// Run: node scripts/gen-mremoteng-fixtures.cjs crates/app/src/import/fixtures
const out = process.argv[2];
function gcm(pw, plain, iter = 1000) {
  const salt = crypto.randomBytes(16), nonce = crypto.randomBytes(16);
  const key = crypto.pbkdf2Sync(Buffer.from(pw, 'latin1'), salt, iter, 32, 'sha1');
  const c = crypto.createCipheriv('aes-256-gcm', key, nonce, { authTagLength: 16 });
  c.setAAD(salt);
  const ct = Buffer.concat([c.update(plain, 'utf8'), c.final()]);
  return Buffer.concat([salt, nonce, ct, c.getAuthTag()]).toString('base64');
}
function cbc(pw, plain) {
  const key = crypto.createHash('md5').update(pw, 'utf8').digest();
  const iv = crypto.randomBytes(16);
  const c = crypto.createCipheriv('aes-128-cbc', key, iv);
  return Buffer.concat([iv, c.update(plain, 'utf8'), c.final()]).toString('base64');
}
const inh = (u, p, d, port, proto) =>
  `InheritUsername="${u}" InheritPassword="${p}" InheritDomain="${d}" InheritPort="${port}" InheritProtocol="${proto}"`;
const D = 'mR3m';
const a = `<?xml version="1.0" encoding="utf-8"?>
<mrng:Connections xmlns:mrng="http://mremoteng.org" Name="Connections" Export="false" EncryptionEngine="AES" BlockCipherMode="GCM" KdfIterations="1000" FullFileEncryption="false" Protected="${gcm(D, 'ThisIsNotProtected')}" ConfVersion="2.8">
  <Node Name="Produkcja" Type="Container" Expanded="true" Descr="" Hostname="" Protocol="RDP" Port="3389" Username="admin" Domain="CORP" Password="${gcm(D, 'Haslo-Folderu1')}" ${inh(false, false, false, false, false)}>
    <Node Name="win01" Type="Connection" Descr="Serwer plików&#10;piętro 2" Hostname="win01.corp" Protocol="RDP" Port="3389" Username="" Domain="" Password="" ${inh(true, true, true, true, true)} />
    <Node Name="aix01" Type="Connection" Descr="" Hostname="10.0.0.7" Protocol="Telnet" Port="23" Username="root" Domain="" Password="${gcm(D, 'aix-pass')}" ${inh(false, false, false, false, false)} />
    <Node Name="web01" Type="Connection" Descr="" Hostname="web01.corp" Protocol="SSH2" Port="2222" Username="deploy" Domain="CORP" Password="" ${inh(false, false, false, false, false)} />
    <Node Name="vnc01" Type="Connection" Descr="" Hostname="10.0.0.9" Protocol="VNC" Port="5900" Username="" Domain="" Password="" ${inh(false, false, false, false, false)} />
    <Node Name="zly" Type="Connection" Descr="" Hostname="a b;rm" Protocol="SSH2" Port="22" Username="" Domain="" Password="" ${inh(false, false, false, false, false)} />
  </Node>
  <Node Name="router" Type="Connection" Descr="" Hostname="192.168.1.1" Protocol="SSH2" Port="22" Username="admin" Domain="" Password="${gcm(D, 'r0uter')}" ${inh(false, false, false, false, false)} />
</mrng:Connections>
`;
const custom = 'Tajne-haslo-9';
const inner = `<Node Name="db01" Type="Connection" Descr="" Hostname="db01.corp" Protocol="SSH2" Port="22" Username="root" Domain="" Password="${gcm(custom, 'db-pass', 5000)}" ${inh(false, false, false, false, false)} />`;
const b = `<?xml version="1.0" encoding="utf-8"?>
<mrng:Connections xmlns:mrng="http://mremoteng.org" Name="Connections" Export="false" EncryptionEngine="AES" BlockCipherMode="GCM" KdfIterations="5000" FullFileEncryption="true" Protected="${gcm(custom, 'ThisIsProtected', 5000)}" ConfVersion="2.8">${gcm(custom, inner, 5000)}</mrng:Connections>
`;
const c = `<?xml version="1.0" encoding="utf-8"?>
<Connections Name="Connections" Export="False" Protected="${cbc(D, 'ThisIsNotProtected')}" ConfVersion="2.5">
  <Node Name="old-rdp" Type="Connection" Descr="" Hostname="10.1.1.1" Protocol="RDP" Port="3390" Username="adm" Domain="" Password="${cbc(D, 'stare-haslo')}" ${inh(false, false, false, false, false)} />
</Connections>
`;
fs.writeFileSync(`${out}/gcm-default.xml`, a);
fs.writeFileSync(`${out}/gcm-full-custom.xml`, b);
fs.writeFileSync(`${out}/cbc-legacy.xml`, c);
