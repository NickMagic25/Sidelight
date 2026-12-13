#!/bin/zsh
# How the revocation check's test inputs were made (macOS's openssl). Everything is made up: a test authority, a
# certificate it issued (serial 1A2B, its OCSP server named in it), the OCSP question openssl asks about it, and the
# answers that authority gives when it holds the certificate good, then revoked. Running it again makes new keys.
#   make-ocsp-fixtures.sh <folder>
set -euo pipefail
out=${${1:?folder}:A}; tmp=$(mktemp -d)
cd $tmp
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 3650 -subj "/CN=Example Test Authority"
cat > leaf.ext <<EXT
authorityInfoAccess = OCSP;URI:http://ocsp.example.com/ocsp
EXT
openssl req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj "/CN=Example Leaf/OU=ABCDE12345"
openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -set_serial 0x1A2B -days 3650 -extfile leaf.ext -out leaf.pem
openssl ocsp -issuer ca.pem -cert leaf.pem -no_nonce -reqout request.der
end=$(date -u -v+3650d +%y%m%d%H%M%SZ); was=$(date -u +%y%m%d%H%M%SZ)
for state in good revoked; do
  case $state in
    good) print -r -- "V	$end		1A2B	unknown	/CN=Example Leaf/OU=ABCDE12345" > index.txt ;;
    revoked) print -r -- "R	$end	$was	1A2B	unknown	/CN=Example Leaf/OU=ABCDE12345" > index.txt ;;
  esac
  openssl ocsp -index index.txt -rsigner ca.pem -rkey ca.key -CA ca.pem -reqin request.der -respout $state.der \
    -ndays 3650
done
openssl x509 -in ca.pem -outform der -out $out/ca.der
openssl x509 -in leaf.pem -outform der -out $out/leaf.der
cp request.der good.der revoked.der $out/
rm -rf $tmp
