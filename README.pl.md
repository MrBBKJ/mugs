# Mugs

Menedżer sesji SSH, Telnet i RDP dla administratorów, którzy pracują na wielu serwerach, także
starszych (np. IBM AIX). Po lewej drzewo hostów w folderach, po prawej sesje w kartach. Napisany
w Rust, Tauri 2 i Svelte 5.

Nazwa to skrót od „Menedżer Uniwersalny Graficzny Sesji”.

[English](README.md) · Interfejs po polsku i angielsku: domyślnie w języku systemu, do zmiany
w Ustawieniach.

## Co potrafi

- **SSH:** plik klucza, agent SSH albo hasło; bastiony; włączany świadomie tryb starych
  algorytmów dla dawnych serwerów; panel plików SFTP obok sesji.
- **Telnet:** własny klient RFC 854 z negocjacją typu terminala i rozmiaru okna, z widocznym
  ostrzeżeniem.
- **RDP:** wbudowany klient (IronRDP) w osobnym procesie, ze schowkiem tekstu, obrazków i plików
  oraz zmianą rozdzielczości razem z oknem. Na Windows także systemowy klient (`mstsc`), osobno
  albo w karcie.
- **Terminal:** xterm.js; mapy klawiszy VT100, VT220, VT320, aixterm i SCO z edytorem na obrazku
  klawiatury; klawisze programowane przez serwer (UDK); kodowania np. ISO-8859-2, CP852, CP1250;
  dwie sesje obok siebie.
- **Plik z hostami:** jeden plik szyfrowany hasłem głównym (Argon2id + XChaCha20-Poly1305),
  automatyczna blokada, opcjonalne odblokowanie YubiKeyem.
- **Synchronizacja:** plik może leżeć we wspólnym folderze; gdy dwie kopie się różnią, wybierasz
  wersję.
- **Import:** z mRemoteNG (z hasłami) i z `~/.ssh/config`.

Hasła nigdy nie trafiają do interfejsu ani do dziennika. Dane z serwerów (schowek RDP, Telnet,
synchronizowane pliki) są traktowane jako niezaufane i mają limity.

## Stan

Wersja 0.5.2. Główna platforma to Linux. Paczki dla Windows są budowane, ale rzadziej testowane
na prawdziwym Windows; wersja dla macOS jest próbna.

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
[dmgbuild](https://pypi.org/project/dmgbuild/) (`pip install dmgbuild==1.6.7`):

```bash
npm run package -- --bundles app && packaging/macos/build-dmg.sh
```

Wszystkie paczki z jednego Maca (Apple Silicon), do `wydanie/<wersja>/{macos,windows,linux}/`:

```bash
scripts/build-all.sh
```

Albo po kolei: `scripts/build-mac.sh [arm64|x64|all]` (spakowany `Mugs.app` i `.dmg`, gdy jest
dmgbuild), `scripts/build-windows.sh` (instalator NSIS i wersja przenośna w zipie, budowane
krzyżowo; potrzebne `brew install llvm makensis` oraz MSVC CRT i SDK z
`xwin --accept-license splat --output ~/.xwin`), `scripts/build-linux.sh [x64|arm64]` (`.deb`
i `.AppImage` w kontenerze Podmana z `packaging/linux/Containerfile`).

`.github/workflows/package.yml` buduje paczki dla Linuksa, Windows i macOS (Apple Silicon i Intel)
ręcznie, a po tagu `v*` publikuje je też z sumami kontrolnymi jako wydanie na GitHubie.
Paczki nie są podpisane.

### Sprawdzenie (to samo co w CI)

```bash
npm run check && npm run test:ui && npm run build && cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && cargo test --workspace --locked
```

Proces RDP to osobny workspace Cargo (`crates/rdp`), bo IronRDP i russh potrzebują niezgodnych
wersji zależności:

```bash
cargo test --locked --manifest-path crates/rdp/Cargo.toml --target-dir target
```

## Licencja

Do wyboru: Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) albo MIT
([LICENSE-MIT](LICENSE-MIT)).
