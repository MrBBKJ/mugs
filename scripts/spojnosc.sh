#!/usr/bin/env bash
# Mechanical consistency checks for the agent `spojnosc` (run from the project root).
# Prints "OK …" or "ROZNICA …" per check; the agent reads the rest by hand.
set -uo pipefail
[ -f Cargo.toml ] && [ -d crates/app ] || { echo "uruchom z katalogu projektu (multiremotemanager/)"; exit 2; }
bad=0
diff_sets() { # $1 label, $2 file A (name), $3 file B (name)
  local only_a only_b
  only_a=$(comm -23 "$2" "$3" | tr '\n' ' ')
  only_b=$(comm -13 "$2" "$3" | tr '\n' ' ')
  if [ -z "$only_a$only_b" ]; then echo "OK   $1"; else
    bad=1; echo "ROZNICA $1"
    [ -n "$only_a" ] && echo "     tylko w $4: $only_a"
    [ -n "$only_b" ] && echo "     tylko w $5: $only_b"
  fi
}
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT

# 1. Version: every place that carries it.
echo "== Wersja"
{
  # Only the [package] / [workspace.package] version, not a dependency's.
  pkgver() { awk '/^\[/{p = ($0 == "[package]" || $0 == "[workspace.package]")} p && /^version = "/{gsub(/^version = "|"$/, ""); print; exit}' "$1"; }
  for f in Cargo.toml crates/*/Cargo.toml; do v=$(pkgver "$f"); [ -n "$v" ] && echo "$f $v"; done
  echo "tauri.conf.json $(sed -n 's/^  "version": "\(.*\)",$/\1/p' crates/app/tauri.conf.json | head -1)"
  echo "package.json $(sed -n 's/^  "version": "\(.*\)",$/\1/p' package.json | head -1)"
  echo "package-lock.json $(sed -n 's/^  "version": "\(.*\)",$/\1/p' package-lock.json | head -1)"
  echo "mock.ts $(sed -n "s/.*case 'app_version': return '\([^']*\)'.*/\1/p" ui/src/lib/mock.ts | sed 's/-dev$//')"
} > "$t/ver"
if [ "$(awk '{print $2}' "$t/ver" | sort -u | wc -l)" = 1 ]; then echo "OK   wersja $(awk 'NR==1{print $2}' "$t/ver") wszędzie"; else bad=1; echo "ROZNICA wersja:"; sed 's/^/     /' "$t/ver"; fi

# 2. IPC contract: backend commands, api.ts calls, mock cases.
echo "== Polecenia IPC (main.rs ↔ api.ts ↔ mock.ts)"
sed -n '/generate_handler!\[/,/\]/p' crates/app/src/main.rs | grep -o '[a-z_:]*[a-z_],' | tr -d ',' | sed 's/.*:://' | sort -u > "$t/rust"
grep -o "call<[^(]*>('[a-z_]*'\|call('[a-z_]*'" ui/src/lib/api.ts | grep -o "'[a-z_]*'" | tr -d "'" | sort -u > "$t/api"
grep -o "case '[a-z_]*'" ui/src/lib/mock.ts | grep -o "'[a-z_]*'" | tr -d "'" | sort -u | comm -12 - <(sort -u "$t/rust" "$t/api") > "$t/mock"
diff_sets "backend ↔ api.ts" "$t/rust" "$t/api" backend api.ts
comm -23 "$t/api" "$t/mock" > "$t/nomock"
if [ -s "$t/nomock" ]; then bad=1; echo "ROZNICA api.ts ↔ mock.ts"; echo "     bez obsługi w atrapie: $(tr '\n' ' ' < "$t/nomock")"; else echo "OK   api.ts ↔ mock.ts"; fi

# 3. Master password rule: backend constant and what the UI and the mock say.
echo "== Hasło główne"
min=$(sed -n 's/.*MIN_PASSWORD_CHARS: usize = \([0-9]*\);/\1/p' crates/app/src/store.rs)
echo "     backend: $min znaków (crates/app/src/store.rs)"
pat='minlength="[0-9]*"\|Co najmniej [0-9]* znak\|\[\.\.\.p\]\.length >= [0-9]*\|password\.length < [0-9]*\|new\.length < [0-9]*'
grep -n "$pat" ui/src/lib/Unlock.svelte ui/src/lib/FilePanel.svelte ui/src/lib/mock.ts | sed 's/^/     /'
others=$(grep -ho "$pat" ui/src/lib/Unlock.svelte ui/src/lib/FilePanel.svelte ui/src/lib/mock.ts | grep -o '[0-9]*' | sort -u | grep -vx "$min")
if [ -n "$others" ]; then bad=1; echo "ROZNICA hasło główne: w UI/atrapie także $others"; else echo "OK   hasło główne $min wszędzie"; fi

# 4. The program's earlier name in what users see (some uses are kept on purpose: moving data from the old folder, package replaces).
echo "== Stara nazwa w tekstach dla użytkownika (do oceny ręcznej)"
grep -rn --include='*.svelte' --include='*.ts' -i 'menedżer sesji\|multiremotemanager' ui/src | grep -v '^\s*//' | sed 's/^/     /' | head -20
grep -rn -i 'menedżer sesji\|multiremotemanager' packaging crates/app/tauri*.json 2>/dev/null | sed 's/^/     /' | head -20

exit $bad
