# Builds the folder the by-hand SFTP test expects (crates/app/src/sftp.rs, `real_server`).
# Run on the server as an ordinary user: ssh user@host sh -s < scripts/sftp-test-folder.sh
# Prints the folder (MRM_SFTP_DIR) and the sha256 of duzy.bin (MRM_SFTP_SHA). A fresh folder
# each time (mktemp): nothing is removed, and no fixed path in /tmp can be taken over.
set -eu; D=$(mktemp -d /tmp/mrm-sftp-test.XXXXXX); mkdir "$D/podfolder"; cd "$D"
echo "zwykly plik" > zwykly.txt
echo "echo hej" > .bashrc
printf "latin2\n" > "$(printf "\261\346.txt")"
printf "bidi\n" > "$(printf "a\342\200\256b.txt")"
head -c 5242880 /dev/urandom > duzy.bin
ln -s podfolder link-do-folderu
echo "w srodku" > podfolder/wewnatrz.txt
printf "istnieje\n" > istniejacy.txt
echo "$D"
sha256sum duzy.bin | cut -d' ' -f1
