<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/banner-dark.png">
    <img src="docs/banner.png" width="480" alt="Mugs">
  </picture>
</h1>

<img src="https://img.shields.io/badge/version-0.7.0-3cc8b4" alt="version 0.7.0">
<img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="license MIT OR Apache-2.0">
<img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey" alt="platform Linux, Windows, macOS">
<img src="https://img.shields.io/badge/protocols-SSH%20%7C%20Telnet%20%7C%20RDP-5b6b7d" alt="protocols SSH, Telnet, RDP">

Menedżer sesji SSH, Telnet i RDP dla administratorów, którzy pracują na wielu serwerach, także
starszych (np. IBM AIX). Po lewej drzewo hostów w folderach, po prawej sesje w kartach. Napisany
w Rust, Tauri 2 i Svelte 5.

Interfejs po polsku i angielsku: domyślnie w języku systemu, do zmiany w Ustawieniach.
[English](README.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/main-pl-dark.webp">
  <img src="docs/assets/img/main-pl-light.webp" alt="Mugs: po lewej drzewo hostów, po prawej dwie sesje SSH obok siebie, AIX i Debian">
</picture>

## Co potrafi

- **SSH:** plik klucza, agent SSH, hasło, certyfikaty SSH (z datą ważności przy hoście i
  ostrzeżeniem przed jej końcem) albo Kerberos (eksperymentalnie); zaufane urzędy certyfikacji; bastiony; włączany świadomie tryb starych algorytmów
  dla dawnych serwerów; panel plików SFTP obok sesji (na Linuksie pliki i foldery można na niego przeciągnąć); przekierowanie portów dla hosta, lokalne
  (`-L`) i zdalne (`-R`); samoczynne ponowne łączenie.
- **Telnet:** własny klient RFC 854 z negocjacją typu terminala i rozmiaru okna, z widocznym
  ostrzeżeniem.
- **RDP:** wbudowany klient (IronRDP) w osobnym procesie, z dźwiękiem z serwera, schowkiem tekstu,
  obrazków i plików (także całych folderów) oraz zmianą rozdzielczości razem z oknem. Pliki
  skopiowane na serwerze trafiają od razu do schowka tego komputera albo czekają, aż je zapiszesz.
  Hostowi można pozwolić na używanie kart inteligentnych i YubiKeya (PIV) z tego komputera, gdy
  zezwolisz na to na tym komputerze; przeglądarka na serwerze może logować się kluczem FIDO2
  podłączonym tutaj, za każdym razem pytając. Serwerowi można udostępnić foldery i drukarki tego
  komputera (foldery tylko do odczytu albo z zapisem); pełny ekran, skala dla hosta i tryb słabego
  łącza. Logowanie Kerberos (eksperymentalnie). Na Windows także systemowy klient (`mstsc`), osobno
  albo w karcie.
- **Terminal:** xterm.js; szukanie w treści; mapy klawiszy VT100, VT220, VT320, aixterm i SCO z
  edytorem na obrazku klawiatury; klawisze programowane przez serwer (UDK); kodowania np.
  ISO-8859-2, CP852, CP1250.
- **Praca na wielu sesjach:** podział karty obok siebie albo jedna pod drugą, siatka do 16 sesji;
  pisanie do kilku naraz; układy robocze zapisane pod nazwą; notatki o połączeniach; zapisane polecenia; powiadomienie, gdy długie polecenie się skończy;
  zapis sesji do folderu.
- **Plik z hostami:** jeden plik szyfrowany hasłem głównym (Argon2id + XChaCha20-Poly1305),
  automatyczna blokada, opcjonalne odblokowanie YubiKeyem.
- **Synchronizacja:** plik może leżeć we wspólnym folderze; gdy dwie kopie się różnią, wybierasz
  wersję.
- **Import i eksport:** z mRemoteNG (z hasłami), z `~/.ssh/config` i z plików `.rdp`; wybrane
  hosty, foldery i ustawienia można wyeksportować do pliku i wczytać na innym komputerze.
- **Wygląd i klawisze:** motywy jasne, ciemne i własny, osobny wygląd terminala dla hosta, kolor
  karty dla hosta albo folderu, skróty do zmiany. Przełączanie kart i paneli działa też w sesji.
  Na macOS skróty pokazują klawisze Maca (⌘ ⌥ ⇧).

To, co host robi sam po zalogowaniu (jego polecenia i przekierowanie portów), i to, co serwer RDP
dostaje z tego komputera (karty inteligentne, a na Linuksie i macOS także foldery i drukarki; z klientem
Windows dyski i drukarki), działa na
danym komputerze dopiero, gdy na to zezwolisz. Po każdej zmianie Mugs pyta znowu.

Hasła nigdy nie trafiają do interfejsu ani do dziennika. Dane z serwerów (schowek RDP, Telnet,
synchronizowane pliki) są traktowane jako niezaufane i mają limity.

Edytor map klawiszy pokazuje, który klawisz PC wysyła który klawisz VT220.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/keymap-pl-dark.webp">
  <img src="docs/assets/img/keymap-pl-light.webp" alt="Edytor map klawiszy: klawiatura VT220 nad klawiaturą PC, F1 przypisany do PF1">
</picture>

Motywy programu i domyślny wygląd terminala, który hosty dziedziczą.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/appearance-pl-dark.webp">
  <img src="docs/assets/img/appearance-pl-light.webp" alt="Ustawienia, Wygląd: sześć motywów programu i domyślny wygląd terminala">
</picture>

## Pobierz

Paczki każdej wersji są na stronie [Releases](../../releases), razem z sumami SHA-256:

- **Linux:** `.deb` i `.AppImage` (`PKGBUILD` dla Arch Linux jest w `packaging/arch`). Żeby obraz RDP
  liczyła karta graficzna, doinstaluj `gstreamer1.0-plugins-bad` (gdy go brakuje, Mugs poda nazwę
  pakietu); bez tego liczy go procesor. Drukarki na serwerze RDP wymagają `lp` z CUPS
- **Windows:** instalator `.exe`
- **macOS:** `.dmg` dla Apple Silicon i Intel

Od wersji 0.6 GitHub potwierdza też, że paczka powstała z tego repozytorium. Pobrany plik
sprawdzisz tak: `gh attestation verify <plik> --repo MrBBKJ/mugs`.

Mugs powiadamia o nowej wersji: raz dziennie pyta GitHuba o numer najnowszego wydania. Nie wysyła
nic o Tobie ani o hostach i niczego nie instaluje. Wyłączysz to w Ustawieniach: O programie,
Nowe wersje programu.

Paczki nie są podpisane, więc przy pierwszym uruchomieniu system ostrzega. Na Windows wybierz
„Więcej informacji”, potem „Uruchom mimo to”. Na macOS spróbuj raz otworzyć program,
potem wybierz „Otwórz mimo to” w Ustawieniach systemowych, Prywatność i ochrona.

## Stan

Wersja 0.7.0. Linux, Windows i macOS są wspierane tak samo.

Problem z bezpieczeństwem zgłoś prywatnie, jak opisuje [SECURITY.md](SECURITY.md).

## Budowanie

Wszędzie: Rust stable i Node.js 22+ z npm.

- **Linux:** `webkit2gtk-4.1`, `libsoup-3.0`, `gtk3`, `librsvg`, kompilator C i `pkg-config`.
- **Windows:** Visual Studio Build Tools z „Programowanie aplikacji klasycznych w C++” (MSVC
  i Windows SDK); WebView2 (jest w Windows 10 i 11).
- **macOS:** Xcode Command Line Tools (`xcode-select --install`).

```bash
npm ci
```

```bash
npm run tauri dev
```

Paczki (Linux; na Windows `nsis`):

```bash
npm run package -- --bundles deb,appimage
```

Na macOS najpierw aplikacja, potem obraz dysku przez
[dmgbuild](https://pypi.org/project/dmgbuild/) (`pip install --require-hashes --only-binary :all: -r packaging/macos/dmg-requirements.txt`):

```bash
npm run package -- --bundles app && packaging/macos/build-dmg.sh
```

`.github/workflows/package.yml` buduje paczki dla Linuksa, Windows i macOS (Apple Silicon i Intel)
ręcznie, a po tagu `v*` publikuje je też z sumami kontrolnymi jako wydanie na GitHubie.

### Sprawdzenie (to samo co w CI)

```bash
npm run check && npm run test:ui && npm run build && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
```

Proces RDP to osobny workspace Cargo (`crates/rdp`), bo IronRDP i russh potrzebują niezgodnych
wersji zależności. Jego testy uruchamiają testowy serwer RDP, trzeci workspace
(`crates/rdp-testserver`), który nigdy nie trafia do wydania. CI sprawdza też oba:

```bash
cargo fmt --manifest-path crates/rdp/Cargo.toml --check && cargo clippy --manifest-path crates/rdp/Cargo.toml --all-targets --locked -- -D warnings && cargo test --locked --manifest-path crates/rdp/Cargo.toml --target-dir target
cargo fmt --manifest-path crates/rdp-testserver/Cargo.toml --check && cargo clippy --manifest-path crates/rdp-testserver/Cargo.toml --all-targets --locked -- -D warnings
```

CI uruchamia też `cargo deny check`, `cargo audit` i `npm audit` (zob. `.github/workflows/ci.yml`).

## Układ

| Ścieżka | Co to jest |
|---|---|
| `crates/app` | warstwa Tauri: sesje, ustawienia, blokada pliku |
| `crates/vault` | zaszyfrowany plik hostów |
| `crates/model` | drzewo hostów, dziedziczenie, mapy klawiszy |
| `crates/ssh`, `crates/telnet` | klienci protokołów |
| `crates/tcp` | łączenie, wspólne dla SSH, Telnetu i RDP |
| `crates/rdp`, `crates/rdp-proto` | proces RDP i jego protokół |
| `crates/rdp-testserver` | serwer RDP do testów RDP (nie trafia do wydania) |
| `crates/h264` | obraz H.264 sesji RDP, dekodowany przez system |
| `crates/sync` | wykrywanie zmian i konfliktów synchronizowanych plików |
| `crates/mstsc`, `crates/keygrab` | systemowy klient RDP Windows i przechwytywanie klawiszy |
| `crates/yubikey` | odblokowanie YubiKeyem, klucze bezpieczeństwa FIDO2 |
| `crates/scard` | karty inteligentne (PC/SC) w sesjach RDP |
| `crates/gss` | logowanie Kerberos biletem z systemu (GSS-API, SSPI) |
| `crates/lang` | polskie i angielskie teksty backendu |
| `ui/` | frontend w Svelte |
| `packaging/` | paczki dla Linuksa (deb, AppImage, Arch Linux) i obraz dysku macOS |

## Licencja

Do wyboru: Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) albo MIT
([LICENSE-MIT](LICENSE-MIT)). Dołączone czcionki Inter i JetBrains Mono: SIL Open Font License 1.1
([LICENSE-FONTS](LICENSE-FONTS)).

Jeśli nie zaznaczysz inaczej, każdy wkład świadomie zgłoszony do włączenia w projekt, w rozumieniu
licencji Apache-2.0, jest licencjonowany podwójnie jak wyżej, bez dodatkowych warunków.
