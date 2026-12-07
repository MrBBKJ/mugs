# Builds the folder the by-hand SFTP test expects (crates/app/src/sftp.rs, `real_server`).
# Run on the server: ssh root@host sh -s < scripts/sftp-test-folder.sh  (prints the sha256 of duzy.bin)
set -e; D=/tmp/mrm-sftp-test; rm -rf $D; mkdir -p $D/podfolder; cd $D
echo "zwykly plik" > zwykly.txt
echo "echo hej" > .bashrc
printf "latin2\n" > "$(printf "\261\346.txt")"
printf "bidi\n" > "$(printf "a\342\200\256b.txt")"
head -c 5242880 /dev/urandom > duzy.bin
ln -s podfolder link-do-folderu
echo "w srodku" > podfolder/wewnatrz.txt
printf "istnieje\n" > istniejacy.txt
sha256sum duzy.bin | cut -d' ' -f1
