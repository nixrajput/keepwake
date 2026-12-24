#!/usr/bin/env bash
# Tests the dates and the chain of the signing keys with keys that exist only during this test.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

make() { KEYS_FOLDER=$1 TODAY=$2 bash "$here/new-key.sh" "${@:3}" 2>/dev/null; }
# $1 folder, $2 day, $3 the key that must be picked or "none", $4 "warn" if a warning must appear.
check() {
    local picked warned=
    picked=$(bash "$here/pick-key.sh" "$1" "$2" 2>log) || picked=none
    if grep -q '^::warning::' log; then warned=warn; fi
    [ "$picked $warned" = "${3/#20/$1/20}${3:+ }${4:-}" ] ||
        { echo "FAILED: $1 on $2 gave '$picked $warned', not '$3 ${4:-}'. $(cat log)" >&2 && exit 1; }
}
must_not() { ! "$@" || { echo "FAILED, passed by mistake: $*" >&2 && exit 1; }; }

mkdir none one two leak
check none 2027-01-15 none

make one 2027-01-15 </dev/null >one.pem
one=2027-01-15.pub.pem
check one 2027-01-14 none
check one 2027-01-15 $one
check one 2027-11-14 $one
check one 2027-11-15 $one warn
check one 2028-01-14 $one warn
check one 2028-01-15 none
check one 2029-01-01 none

# Two valid keys: the newer one signs, from its first day on.
cp one/* two/
make two 2027-11-20 <one.pem >two.pem
check two 2027-11-19 $one warn
check two 2027-11-20 2027-11-20.pub.pem
check two 2028-02-01 2027-11-20.pub.pem
must_not make two 2028-01-01 <one.pem >/dev/null

# If the old key cannot sign, no public key stays behind, and the next try works.
cp -R one failed
real=$(command -v openssl)
mkdir bin
cat >bin/openssl <<END
#!/bin/sh
[ "\$1" != pkeyutl ] || exit 1
exec "$real" "\$@"
END
chmod +x bin/openssl
(PATH=$PWD/bin:$PATH && must_not make failed 2027-11-20 <one.pem >nothing)
[ ! -s nothing ]
[ "$(ls failed)" = "$one" ]
make failed 2027-11-20 <one.pem >/dev/null
check failed 2027-11-20 2027-11-20.pub.pem

# A changed date or a missing signature breaks the chain.
cp -R two changed
sed -i.bak 's/^Expires: 2028-11-20/Expires: 2030-11-20/' changed/2027-11-20.pub.pem
check changed 2027-12-01 none
cp -R two unsigned
mv unsigned/2027-11-20.pub.pem.sig gone
check unsigned 2027-12-01 none
# A later end in an unsigned first key does not give it more than 12 months.
cp -R one longer
sed -i.bak 's/^Expires: 2028-01-15/Expires: 2030-01-15/' longer/$one
check longer 2028-01-15 none

cp one/* leak/
make leak 2027-03-01 --leaked 2027-01-15 </dev/null >new.pem
check leak 2027-02-28 none
check leak 2027-03-01 2027-03-01.pub.pem

# A key that leaks on its first day is replaced on that day, and the change after it works.
make leak 2027-03-01 --leaked 2027-03-01 </dev/null >again.pem
check leak 2027-03-01 2027-03-01_2.pub.pem
check leak 2028-01-01 2027-03-01_2.pub.pem warn
must_not make leak 2028-01-10 <new.pem >/dev/null
make leak 2028-01-10 <again.pem >/dev/null
check leak 2028-01-10 2028-01-10.pub.pem
must_not make leak 2028-01-10 <again.pem >/dev/null

# If an older key leaks, the newest one stays, and no key is made.
make two 2027-12-01 --leaked 2027-01-15 </dev/null >nothing
[ ! -s nothing ]
check two 2027-12-01 2027-11-20.pub.pem
must_not make two 2027-12-01 --leaked 2027-01-15 </dev/null >/dev/null
must_not make two 2027-12-01 --leaked 2027-02-02 </dev/null >/dev/null
must_not make two 2027-12-01 --leaked </dev/null >/dev/null

make none 2028-02-29 </dev/null >/dev/null
check none 2029-02-27 2028-02-29.pub.pem warn
check none 2029-02-28 none
echo "The right key signs on each day, and a broken chain is refused."
