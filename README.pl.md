<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/banner-dark.png">
    <img src="docs/banner.png" width="480" alt="Mugs">
  </picture>
</h1>

<img src="https://img.shields.io/badge/version-0.9.0-3cc8b4" alt="version 0.9.0">
<img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="license MIT OR Apache-2.0">
<img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey" alt="platform Linux, Windows, macOS">
<img src="https://img.shields.io/badge/protocols-SSH%20%7C%20Telnet%20%7C%20RDP%20%7C%20VNC-5b6b7d" alt="protocols SSH, Telnet, RDP, VNC">

SSH, Telnet, RDP i VNC w jednym oknie, dla administratorów, którzy mają pod opieką wiele serwerów,
także starych (np. IBM AIX). Hosty są w drzewie folderów, sesje w kartach, a hasła w jednym
zaszyfrowanym pliku. Działa na Linuksie, Windows i macOS, po polsku i angielsku.

[Strona](https://mrbbkj.github.io/mugs/pl/) | [Pobierz](#pobierz) | [English](README.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/main-pl-dark.webp">
  <img src="docs/assets/img/main-pl-light.webp" alt="Mugs: po lewej drzewo hostów, po prawej dwie sesje SSH obok siebie, AIX i Debian">
</picture>

## Pobierz

Paczki są na stronie [Releases](../../releases), razem z sumami SHA-256.

| System | Paczka | Pierwsze uruchomienie |
|---|---|---|
| Linux, x86-64 | `.deb` albo `.AppImage`; `PKGBUILD` dla Arch Linux w `packaging/arch` | |
| Windows 10 i 11, x86-64 | instalator `.exe` | „Więcej informacji”, potem „Uruchom mimo to” |
| macOS, Apple Silicon (M1 i nowsze) | `.dmg` | Spróbuj raz otworzyć program, potem „Otwórz mimo to” w Ustawieniach systemowych, Prywatność i ochrona. Zezwól na dostęp do sieci lokalnej, gdy system o to zapyta |

Przy pierwszym uruchomieniu system ostrzega, bo paczki nie są podpisane.

**Z terminala i z linków:** `mugs nazwa` wyszukuje wśród Twoich hostów, a linki `ssh://` i `rdp://` otwierają się
w Mugs. Nic nie łączy się bez potwierdzenia, a link z hasłem jest odrzucany. Instalator Windows i paczki dla Linuksa
same ustawiają polecenie `mugs`. Na macOS dopisz do `~/.zshrc`:

```sh
mugs() { open -na Mugs --args "$@"; }
```

AppImage podlinkuj do katalogu z `PATH`:

```sh
ln -s ~/Applications/Mugs.AppImage ~/.local/bin/mugs
```

**Aktualizacja z wersji starszej niż 0.7.1:** plik z hostami dostaje nowy format i starsze wersje już go potem nie
otworzą. Zaktualizuj wszystkie komputery, które korzystają z tego pliku.

**Co jest sprawdzone:** Mugs powstaje na Linuksie. Testy automatyczne są uruchamiane na wszystkich
trzech systemach, ale wersji na Windows i macOS nikt jeszcze nie sprawdził ręcznie.

## Co potrafi

- **SSH:** klucze, agent SSH, hasła, certyfikaty, kody jednorazowe (2FA), bastiony, przekierowanie
  portów (`-L`, `-R`, `-D`) z widokiem tuneli, w którym każdą regułę włączysz i wyłączysz
- **SFTP:** pliki obok terminala; pobieranie całych folderów, wysyłanie przez przeciągnięcie
- **RDP:** dźwięk, schowek z plikami, kilka monitorów, udostępnianie folderów, drukarek i kart
  inteligentnych
- **VNC i Telnet:** wbudowana obsługa, z wyraźnym ostrzeżeniem o braku szyfrowania
- **Wiele sesji naraz:** podział karty, siatka do 16 sesji, pisanie do kilku jednocześnie, zapisane
  polecenia i układy
- **Stare systemy:** mapy klawiszy VT100, VT220, VT320, aixterm i SCO, starsze kodowania, a po
  włączeniu także stare algorytmy SSH
- **Proxmox VE:** maszyny wirtualne i kontenery w drzewie hostów, z konsolą, uruchamianiem i
  zamykaniem
- **Dodatki:** monitor zasobów, usługi i logi, Docker, dyski, sieć, aktualizacje, bezpieczeństwo
- **Import:** mRemoteNG z hasłami, PuTTY, RDCMan, `~/.ssh/config`, pliki `.rdp`
- **Linki:** Ctrl+klik (⌘+klik na Macu) otwiera adres www z terminala
- **Okno i zasobnik:** własny pasek tytułu (systemowy jako opcja w Ustawieniach); ikona w zasobniku
  pokazuje stan i daje polecenia Pokaż okno, Zablokuj i Zakończ
- **Poza tym:** lokalny terminal, port szeregowy, notatki, zapis sesji, motywy, własne skróty

Więcej o każdej funkcji: [Szczegóły](#szczegóły).

## Bezpieczeństwo

- Plik z hostami jest szyfrowany hasłem głównym (Argon2id, XChaCha20-Poly1305). Może się sam
  blokować, a odblokujesz go też YubiKeyem.
- Zapisane hasła nigdy nie trafiają do interfejsu ani do dziennika błędów.
- To, co plik z hostami każe zrobić komputerowi (przekierowanie portów, polecenia po zalogowaniu,
  udostępnienie folderów lub kart inteligentnych, RDP bez NLA), czeka, aż zezwolisz na to na tym
  komputerze. Po każdej zmianie Mugs pyta znowu.
- Dane z serwerów i synchronizowane pliki są traktowane jako niezaufane i mają limity rozmiaru.
- Telnet i VNC nie szyfrują połączenia, a serwer VNC nie jest sprawdzany.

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

`.github/workflows/package.yml` buduje paczki dla Linuksa, Windows i macOS (Apple Silicon)
ręcznie, a po tagu `v*` publikuje je też z sumami kontrolnymi jako wydanie na GitHubie.

## Szczegóły

### SSH i SFTP

- Logowanie plikiem klucza, przez agenta SSH, hasłem, certyfikatem albo przez Kerberos
  (eksperymentalnie). Przy certyfikacie widać datę ważności, a Mugs ostrzega przed jej końcem. Możesz
  wskazać zaufane urzędy certyfikacji.
- Działają pytania serwera: kody jednorazowe i nowe hasło, gdy serwer go zażąda.
- Przekierowanie portów ustawiasz dla hosta. Tunel SOCKS5 (`-D`) nasłuchuje tylko na tym komputerze.
  Tunele… w menu pokazują reguły otwartej sesji, a każdą możesz tam włączyć albo wyłączyć.
- Panel SFTP może podążać za folderem terminala. Mugs pyta, zanim zastąpi plik na serwerze.
- Dla hostów SSH, Telnet i RDP możesz włączyć ponowne łączenie po zerwaniu sesji.

### RDP

- Wbudowany klient (IronRDP) działa w osobnym procesie. Pulpit zmienia rozdzielczość razem z oknem,
  można go pokazać na pełnym ekranie, w osobnym oknie albo na kilku monitorach. Skalę ustawiasz dla
  hosta, jest też tryb słabego łącza.
- Schowek przenosi tekst, obrazki, pliki i całe foldery. Pliki skopiowane na serwerze trafiają od razu
  do schowka tego komputera albo czekają, aż je zapiszesz.
- Foldery udostępniasz tylko do odczytu albo z zapisem. Drukarki działają na Linuksie (potrzebne `lp`
  z CUPS) i macOS, a na Windows przez klienta systemowego.
- Serwer może używać kart inteligentnych i YubiKeya (PIV) z tego komputera. Przeglądarka na serwerze
  może logować się kluczem FIDO2 podłączonym tutaj; za każdym razem zobaczysz pytanie o zgodę.
- Na Windows działa też klient systemowy (`mstsc`), osobno albo w karcie.
- Logowanie przez Kerberos jest eksperymentalne.
- Serwer bez NLA jest odrzucany, chyba że host ma włączone „Pozwól bez NLA”. Hasło trafia wtedy do
  serwera wewnątrz TLS, a sprawdzany jest tylko certyfikat.
- Serwer pulpitu zdalnego KDE wymaga tej opcji oraz H.264 po stronie serwera (np. na Fedorze pełnego
  ffmpeg z RPM Fusion).
- Żeby na Linuksie obraz RDP dekodowała karta graficzna, doinstaluj `gstreamer1.0-plugins-bad`. Gdy go
  brakuje, Mugs poda nazwę właściwego pakietu; bez niego pracuje procesor.

### VNC i Telnet

- Do VNC logujesz się hasłem albo kontem udostępniania ekranu macOS. Schowek przenosi tekst.
- Telnet to własny klient RFC 854. Uzgadnia z serwerem typ terminala i rozmiar okna.

### Terminal i klawisze

- Szukanie w treści, klawisze programowane przez serwer (UDK), kodowania takie jak ISO-8859-2, CP852 i
  CP1250.
- Edytor map klawiszy pokazuje, który klawisz PC wysyła który klawisz VT220:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/img/keymap-pl-dark.webp">
  <img src="docs/assets/img/keymap-pl-light.webp" alt="Edytor map klawiszy: klawiatura VT220 nad klawiaturą PC, F1 przypisany do PF1">
</picture>

### Sesje i wygląd

- Szybkie łączenie przyjmuje `użytkownik@host`, `host:port`, `telnet://host` albo `rdp://host` i nie
  zapisuje hosta.
- Mugs może dać znać, gdy długie polecenie się skończy, i zapisywać sesje do folderu.
- Motyw może być jasny, ciemny albo własny. Host może mieć swój wygląd terminala, a host lub folder
  swój kolor karty.

### Proxmox VE i dodatki

- Po podaniu tokenu API maszyny serwera Proxmox VE pojawiają się pod nim w drzewie. Otworzysz ekran
  maszyny wirtualnej albo terminal kontenera, połączysz się przez SSH, RDP lub VNC, uruchomisz maszynę,
  zamkniesz jej system albo ją wyłączysz.
- Dodatki działają na serwerze sesji SSH. Oficjalne są przeznaczone dla serwerów z Linuksem; Docker
  działa też na macOS.
- Dodatek jest pobierany z repozytorium, pokazuje swoje polecenia i działa dopiero, gdy zatwierdzisz go
  na tym komputerze. Siedem oficjalnych leży w `addons/` i jest sprawdzanych sumami SHA-256 wpisanymi w
  program. Inne pochodzą z repozytorium na GitHubie, w którym jest plik `mugs-addon.json`.

### Plik z hostami

- Plik może leżeć we wspólnym folderze. Gdy dwie kopie się różnią, wybierasz wersję osobno dla każdego
  hosta.
- Wybrane hosty, foldery i ustawienia wyeksportujesz do pliku i wczytasz na innym komputerze.
- Po zmianie hasła Mugs pyta, czy usunąć kopie na tym komputerze, które nadal otwierają się starym
  hasłem.

### Aktualizacje, dziennik błędów i pochodzenie paczek

- Raz dziennie Mugs pyta GitHuba o numer najnowszego wydania. Nie wysyła nic o Tobie ani o hostach i
  niczego nie instaluje. Wyłączysz to w Ustawieniach: O programie, Nowe wersje programu.
- Dziennik błędów zostaje na Twoim komputerze i zawiera tylko stałe kody i liczby. Do zgłoszenia błędu
  skopiujesz go w Ustawieniach, O programie.
- Czy paczka powstała na GitHubie z tego repozytorium, sprawdzisz tak:
  `gh attestation verify <plik> --repo MrBBKJ/mugs`.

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

### Układ repozytorium

| Ścieżka | Co to jest |
|---|---|
| `crates/app` | warstwa Tauri: sesje, ustawienia, blokada pliku |
| `crates/vault` | zaszyfrowany plik hostów |
| `crates/model` | drzewo hostów, dziedziczenie, mapy klawiszy |
| `crates/ssh`, `crates/telnet` | klienci protokołów |
| `crates/local` | lokalny terminal i port szeregowy |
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
| `addons/` | oficjalne dodatki |
| `vendor/` | zmieniona kopia biblioteki VNC |
| `packaging/` | paczki dla Linuksa (deb, AppImage, Arch Linux) i obraz dysku macOS |

## Licencja

Do wyboru: Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) albo MIT
([LICENSE-MIT](LICENSE-MIT)). Dołączone czcionki Inter i JetBrains Mono: SIL Open Font License 1.1
([LICENSE-FONTS](LICENSE-FONTS)).

Jeśli nie zaznaczysz inaczej, każdy wkład świadomie zgłoszony do włączenia w projekt, w rozumieniu
licencji Apache-2.0, jest licencjonowany podwójnie jak wyżej, bez dodatkowych warunków.
